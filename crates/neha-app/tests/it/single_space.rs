//! The real `neha serve` entry point on an empty Local Deployment.

#[cfg(feature = "postgres")]
use std::net::SocketAddr;
use std::process::Stdio;
use std::time::Duration;

use futures_util::{SinkExt as _, StreamExt as _};
use neha::surface::{ClientFrame, PROTOCOL_VERSION, ServerFrame};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt as _, BufReader};
use tokio::process::Command;
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

const BIN: &str = env!("CARGO_BIN_EXE_neha");
const METRICS_TOKEN: &str = "0123456789abcdef0123456789abcdef";
const PASSWORD: &str = "correct horse battery";

/// The Workspace root a direct client pairing names on the Space.
fn pairing_workspace() -> String {
    std::env::temp_dir()
        .join("neha-local-ticket-workspace")
        .to_string_lossy()
        .into_owned()
}

/// A real Local `neha serve` with no Hosted backend, already joined as Owner.
struct NoHostedLocalSpace {
    child: tokio::process::Child,
    address: String,
    origin: String,
    session_token: String,
    _directory: tempfile::TempDir,
}

/// Starts a Local Space that cannot provide a Hosted Computer, then joins its
/// Owner through the real CLI exactly as a first run does.
async fn start_no_hosted_local_space() -> NoHostedLocalSpace {
    let directory = tempfile::tempdir().expect("a temporary home");
    let user = directory.path().join("user");
    std::fs::create_dir_all(&user).expect("the user configuration directory");
    let mut child = Command::new(BIN)
        .args(["serve", "--port", "0"])
        .env_clear()
        .env("NEHA_HOME", directory.path())
        .env("HOME", &user)
        .env("XDG_CONFIG_HOME", &user)
        .env("LOCALAPPDATA", &user)
        .env("APPDATA", &user)
        .env("NEHA_DEPLOYMENT_MODE", "local")
        .env("NEHA_BIND", "127.0.0.1")
        // Simulate Windows/macOS where no Hosted sandbox or Worker backend exists.
        .env("NEHA_WORKERS_DISABLED", "true")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("neha serve starts");
    let stderr = child.stderr.take().expect("the server stderr");
    tokio::spawn(async move {
        let mut reader = BufReader::new(stderr).lines();
        while reader.next_line().await.ok().flatten().is_some() {}
    });

    let mut lines = BufReader::new(child.stdout.take().expect("the server stdout")).lines();
    let (address, setup) = tokio::time::timeout(Duration::from_secs(10), async {
        let mut address = None;
        let mut setup = None;
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(found) = line.strip_prefix("Neha is listening on ") {
                address = Some(found.to_owned());
            } else if let Some(found) = line.strip_prefix("Setup: ") {
                setup = Some(found.to_owned());
            }
            if let (Some(address), Some(setup)) = (&address, &setup) {
                return (address.clone(), setup.clone());
            }
        }
        panic!("neha serve exited before printing Setup");
    })
    .await
    .expect("neha serve becomes ready");

    let setup_url = reqwest::Url::parse(&setup).expect("a Setup URL");
    let origin = setup_url.origin().ascii_serialization();
    let credential_path = directory.path().join("credential.json");
    // Run real `neha join` against `http://neha-<hash>.localhost:<port>` with an
    // unreachable HTTP_PROXY to prove Control Plane CLI requests pin `*.localhost`
    // to loopback and bypass system proxies.
    let join = Command::new(BIN)
        .args(["join", &setup, "--name", "Owner"])
        .env_clear()
        .env("NEHA_HOME", directory.path())
        .env("NEHA_CREDENTIAL", &credential_path)
        .env("NEHA_PASSWORD", PASSWORD)
        .env("HTTP_PROXY", "http://127.0.0.1:1")
        .env("http_proxy", "http://127.0.0.1:1")
        .output()
        .await
        .expect("neha join runs");
    assert!(
        join.status.success(),
        "Local join failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&join.stdout),
        String::from_utf8_lossy(&join.stderr)
    );
    let credential: Value = serde_json::from_str(
        &std::fs::read_to_string(&credential_path).expect("saved CLI credential"),
    )
    .expect("credential JSON");
    let session_token = credential["token"]
        .as_str()
        .expect("saved session token")
        .to_owned();
    assert!(!session_token.is_empty());

    NoHostedLocalSpace {
        _directory: directory,
        child,
        address,
        origin,
        session_token,
    }
}

/// Opens the CLI command socket on the canonical `.localhost` origin.
async fn open_space_socket(
    origin: &str,
    session_token: &str,
) -> tokio_tungstenite::WebSocketStream<tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>> {
    let ws_url = format!("{}/api/socket", origin.replacen("http://", "ws://", 1));
    let mut request = ws_url
        .into_client_request()
        .expect("a Space socket request");
    request.headers_mut().insert(
        "authorization",
        format!("Bearer {session_token}")
            .parse()
            .expect("a Bearer header"),
    );
    let (mut socket, _) = neha_computer::daemon::connect_websocket(request, None, true)
        .await
        .expect("connect_websocket dials *.localhost via loopback");
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: Vec::new(),
                time_zone: None,
                release: None,
            })
            .expect("a hello frame")
            .into(),
        ))
        .await
        .expect("the WebSocket hello");
    let _ = tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .expect("the hello reply")
        .expect("a frame")
        .expect("a valid frame");
    socket
}

/// Sends one `bot_list` command and returns the Bot rows.
async fn list_bots(
    socket: &mut tokio_tungstenite::WebSocketStream<
        tokio_tungstenite::MaybeTlsStream<tokio::net::TcpStream>,
    >,
) -> Vec<Value> {
    let id = neha::id::Id::new();
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Command {
                id,
                command: neha::surface::CommandCall::BotList,
            })
            .expect("a bot_list frame")
            .into(),
        ))
        .await
        .expect("send bot_list");
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(frame) = socket.next().await {
            let Message::Text(text) = frame.expect("a socket frame") else {
                continue;
            };
            if let Ok(ServerFrame::Confirmed {
                id: reply_id,
                result,
                ..
            }) = serde_json::from_str::<ServerFrame>(text.as_str())
                && reply_id == id
            {
                return result.as_array().cloned().expect("a bot list array");
            }
        }
        panic!("socket closed before answering bot_list");
    })
    .await
    .expect("bot_list response")
}

#[tokio::test]
async fn empty_home_prints_setup_and_serves_the_default_space_after_one_step_bootstrap() {
    let directory = tempfile::tempdir().expect("a temporary home");
    let ui = directory.path().join("ui");
    std::fs::create_dir_all(ui.join("assets")).expect("the client assets directory");
    std::fs::write(ui.join("index.html"), "<!doctype html><title>Neha</title>")
        .expect("the client entry point");
    std::fs::write(ui.join("assets/app.js"), "console.log('neha')").expect("a client asset");
    // A real server has a per-user configuration directory; the `stdio`
    // credential fence fails closed when the standard locations cannot be
    // resolved, so name them inside the temporary home.
    let user = directory.path().join("user");
    std::fs::create_dir_all(&user).expect("the user configuration directory");

    let mut child = Command::new(BIN)
        .args(["serve", "--port", "0"])
        .env_clear()
        .env("NEHA_HOME", directory.path())
        .env("HOME", &user)
        .env("XDG_CONFIG_HOME", &user)
        .env("LOCALAPPDATA", &user)
        .env("APPDATA", &user)
        .env("NEHA_UI_DIR", &ui)
        .env("NEHA_DEPLOYMENT_MODE", "local")
        .env("NEHA_BIND", "127.0.0.1")
        .env("NEHA_METRICS_TOKEN", METRICS_TOKEN)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .kill_on_drop(true)
        .spawn()
        .expect("neha serve starts");
    let mut lines = BufReader::new(child.stdout.take().expect("the server stdout")).lines();
    let (address, setup) = tokio::time::timeout(Duration::from_secs(10), async {
        let mut address = None;
        let mut setup = None;
        while let Some(line) = lines.next_line().await.expect("a server line") {
            if let Some(value) = line.strip_prefix("Neha is listening on ") {
                address = Some(value.to_owned());
            }
            if let Some(value) = line.strip_prefix("Setup: ") {
                setup = Some(value.to_owned());
            }
            if address.is_some() && setup.is_some() {
                break;
            }
        }
        (
            address.expect("the listening address"),
            setup.expect("the Setup URL"),
        )
    })
    .await
    .expect("neha serve becomes ready");
    let socket = address
        .strip_prefix("http://")
        .expect("a loopback listener");
    let socket = socket
        .parse::<std::net::SocketAddr>()
        .expect("a socket address");
    let setup = reqwest::Url::parse(&setup).expect("a Setup URL");
    let origin = setup.origin().ascii_serialization();
    let host = setup
        .host_str()
        .expect("the canonical Local host")
        .to_owned();
    let authority = setup.authority().to_owned();
    let token = setup.fragment().expect("the one-time token").to_owned();
    assert!(host.starts_with("neha-") && host.ends_with(".localhost"));

    let client = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .resolve(&host, socket)
        .build()
        .expect("a client for the canonical origin");
    let health = client
        .get(format!("{origin}/healthz"))
        .send()
        .await
        .expect("the readiness probe");
    assert_eq!(health.status(), reqwest::StatusCode::OK);
    let setup_page = client
        .get(format!("{origin}/setup"))
        .send()
        .await
        .expect("the setup page");
    assert_eq!(setup_page.status(), reqwest::StatusCode::OK);
    let ready = client
        .get(format!("{origin}/readyz"))
        .send()
        .await
        .expect("the Host readiness response");
    assert_eq!(ready.status(), reqwest::StatusCode::OK);
    let metrics = client
        .get(format!("{origin}/metrics"))
        .send()
        .await
        .expect("the bootstrap metrics response");
    assert_eq!(metrics.status(), reqwest::StatusCode::SERVICE_UNAVAILABLE);
    assert_eq!(
        metrics.text().await.expect("the bootstrap answer"),
        "setup required"
    );

    let setup = client
        .post(format!("{origin}/api/host/setup"))
        .header(reqwest::header::ORIGIN, &origin)
        .json(&json!({
            "token": token,
            "username": "Owner",
            "password": "correct horse battery",
        }))
        .send()
        .await
        .expect("the one-step setup");
    assert_eq!(setup.status(), reqwest::StatusCode::OK);
    let cookie = setup
        .headers()
        .get_all(reqwest::header::SET_COOKIE)
        .iter()
        .filter_map(|value| value.to_str().ok())
        .find_map(|value| {
            let (name, value) = value.split_once('=')?;
            (name == "neha_host")
                .then(|| format!("{name}={}", value.split(';').next().unwrap_or("")))
        })
        .expect("the shared Host cookie");
    let me = client
        .get(format!("{origin}/api/me"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .expect("the default Space Account");
    assert_eq!(me.status(), reqwest::StatusCode::OK);
    let me = me.json::<Value>().await.expect("the Account");
    assert_eq!(me["display_name"], json!("Owner"));
    let config = client
        .get(format!("{origin}/api/host/config"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .expect("the Local deployment config");
    assert_eq!(config.status(), reqwest::StatusCode::OK);
    let config = config.json::<Value>().await.expect("the deployment config");
    let expected = crate::cli::expected_local_space_name().unwrap_or_else(|| "Owner".to_owned());
    assert_eq!(
        config["space_name"],
        json!(expected),
        "a bare neha serve names the first Local Space after this computer"
    );
    let ticket = client
        .post(format!("{origin}/api/computer/ticket"))
        .header(reqwest::header::COOKIE, &cookie)
        .send()
        .await
        .expect("the canonical Local Computer ticket");
    assert_eq!(ticket.status(), reqwest::StatusCode::OK);
    let ticket = ticket.json::<Value>().await.expect("the Local ticket");
    let secret = ticket["ticket"].as_str().expect("a Local ticket secret");
    assert!(!secret.is_empty());
    let paired = client
        .post(format!("{origin}/api/computer/pair"))
        .json(&json!({"ticket": secret}))
        .send()
        .await
        .expect("the Local ticket redemption");
    assert_eq!(paired.status(), reqwest::StatusCode::OK);
    assert!(
        paired.json::<Value>().await.expect("the paired Computer")["credential"]
            .as_str()
            .is_some_and(|credential| !credential.is_empty())
    );
    let forwarded = client
        .post(format!("{origin}/api/computer/ticket"))
        .header(reqwest::header::COOKIE, &cookie)
        .header("x-forwarded-for", "127.0.0.1")
        .send()
        .await
        .expect("the forwarded Local ticket refusal");
    assert_eq!(forwarded.status(), reqwest::StatusCode::FORBIDDEN);
    let mut request = format!("ws://{socket}/api/socket")
        .into_client_request()
        .expect("a Space socket request");
    request
        .headers_mut()
        .insert("host", authority.parse().expect("a Host header"));
    request
        .headers_mut()
        .insert("cookie", cookie.parse().expect("the shared Host cookie"));
    let (mut socket, _) = tokio_tungstenite::connect_async(request)
        .await
        .expect("the shared Host cookie authenticates the WebSocket");
    socket
        .send(Message::Text(
            serde_json::to_string(&ClientFrame::Hello {
                version: PROTOCOL_VERSION,
                capabilities: Vec::new(),
                time_zone: None,
                release: None,
            })
            .expect("a hello frame")
            .into(),
        ))
        .await
        .expect("the WebSocket hello");
    let hello = tokio::time::timeout(Duration::from_secs(5), socket.next())
        .await
        .expect("the WebSocket greeting")
        .expect("a WebSocket frame")
        .expect("a text frame");
    let Message::Text(hello) = hello else {
        panic!("the first WebSocket frame is text");
    };
    assert!(matches!(
        serde_json::from_str::<ServerFrame>(hello.as_str()).expect("a Server frame"),
        ServerFrame::Hello {
            version: PROTOCOL_VERSION,
            ..
        }
    ));
    let metrics = client
        .get(format!("{origin}/metrics"))
        .header(
            reqwest::header::AUTHORIZATION,
            format!("Bearer {METRICS_TOKEN}"),
        )
        .send()
        .await
        .expect("the Local Space metrics");
    assert_eq!(metrics.status(), reqwest::StatusCode::OK);
    let metrics = metrics.text().await.expect("the metrics scrape");
    assert!(metrics.contains("neha_ws_clients 1"), "{metrics}");
    assert!(metrics.contains("neha_record_seq "), "{metrics}");
    let ready = client
        .get(format!("{origin}/readyz"))
        .send()
        .await
        .expect("the default Space readiness");
    assert_eq!(ready.status(), reqwest::StatusCode::OK);
    assert!(directory.path().join("host/host.db").is_file());
    assert!(!directory.path().join("host/operator-token").exists());
    assert_eq!(
        std::fs::read_dir(directory.path().join("spaces"))
            .expect("the Spaces directory")
            .count(),
        1
    );

    child.kill().await.expect("the test server stops");
}

#[tokio::test]
async fn cluster_single_origin_requires_cluster_configuration() {
    let directory = tempfile::tempdir().expect("a temporary home");
    let output = Command::new(BIN)
        .args(["serve", "--port", "0"])
        .env_clear()
        .env("NEHA_HOME", directory.path())
        .env("NEHA_DEPLOYMENT_MODE", "cluster")
        .output()
        .await
        .expect("neha serve runs");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("NEHA_DATABASE_URL"), "{stderr}");
    assert!(!stderr.contains("P2-2"), "{stderr}");
    assert!(!stderr.contains("not supported"), "{stderr}");
}

#[tokio::test]
async fn an_old_flat_home_is_refused_without_changing_its_files() {
    let directory = tempfile::tempdir().expect("a temporary home");
    let legacy = directory.path().join("db").join("neha.sqlite3");
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    std::fs::write(&legacy, b"old record").expect("the legacy record");
    let key = directory.path().join("secrets").join("master.key");
    std::fs::create_dir_all(key.parent().unwrap()).unwrap();
    std::fs::write(&key, b"old key").expect("the legacy key");
    let blob = directory.path().join("blobs").join("file");
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::write(&blob, b"old file").expect("the legacy File");
    let output = Command::new(BIN)
        .args(["serve", "--port", "0"])
        .env_clear()
        .env("NEHA_HOME", directory.path())
        .output()
        .await
        .expect("neha serve runs");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("old flat Space layout"), "{stderr}");
    assert!(stderr.contains("db/neha.sqlite3"), "{stderr}");
    assert!(stderr.contains("archive"), "{stderr}");
    assert_eq!(std::fs::read(&legacy).unwrap(), b"old record");
    assert_eq!(std::fs::read(&key).unwrap(), b"old key");
    assert_eq!(std::fs::read(&blob).unwrap(), b"old file");
    assert!(!directory.path().join("host").exists());
    assert!(!directory.path().join("spaces").exists());
}

#[tokio::test]
async fn a_partially_restored_old_home_without_a_database_is_refused() {
    let directory = tempfile::tempdir().expect("a temporary home");
    let key = directory.path().join("secrets").join("master.key");
    std::fs::create_dir_all(key.parent().unwrap()).unwrap();
    std::fs::write(&key, b"old key").unwrap();
    let blob = directory.path().join("blobs").join("file");
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::write(&blob, b"old file").unwrap();
    let output = Command::new(BIN)
        .args(["serve", "--port", "0"])
        .env_clear()
        .env("NEHA_HOME", directory.path())
        .output()
        .await
        .expect("neha serve runs");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("old flat Space layout"), "{stderr}");
    assert!(stderr.contains("secrets/master.key"), "{stderr}");
    assert_eq!(std::fs::read(&key).unwrap(), b"old key");
    assert_eq!(std::fs::read(&blob).unwrap(), b"old file");
    assert!(!directory.path().join("host").exists());
    assert!(!directory.path().join("spaces").exists());
}

/// The database path of the only Local default Space under one home.
fn default_space_database(home: &std::path::Path) -> std::path::PathBuf {
    let spaces = home.join("spaces");
    let mut entries: Vec<_> = std::fs::read_dir(&spaces)
        .expect("the Spaces directory")
        .map(|entry| entry.expect("a Space directory").path())
        .collect();
    entries.sort();
    assert_eq!(
        entries.len(),
        1,
        "one default Space under {}",
        spaces.display()
    );
    entries[0].join("db").join("neha.sqlite3")
}

#[tokio::test]
async fn a_refused_local_space_store_exits_three_with_the_structured_startup_error() {
    let mut space = start_no_hosted_local_space().await;
    let home = space._directory.path().to_path_buf();
    let user = home.join("user");
    let database = default_space_database(&home);
    let space_id = database
        .parent()
        .and_then(std::path::Path::parent)
        .and_then(std::path::Path::file_name)
        .and_then(std::ffi::OsStr::to_str)
        .expect("the Space id directory")
        .to_owned();

    // Stop the running server so the next start owns the Space home, then make
    // the saved projection refuse the next open the way an interrupted rebuild
    // does. The Desktop app relies on the one structured line and status 3.
    space.child.kill().await.expect("the server stops");
    space.child.wait().await.expect("the server exits");
    neha_record_sql::store::sqlite::refuse_open_for_test(&database)
        .await
        .expect("the Space database refuses the next open");

    let output = tokio::time::timeout(
        Duration::from_secs(20),
        Command::new(BIN)
            .args(["serve", "--port", "0"])
            .env_clear()
            .env("NEHA_HOME", &home)
            .env("HOME", &user)
            .env("XDG_CONFIG_HOME", &user)
            .env("LOCALAPPDATA", &user)
            .env("APPDATA", &user)
            .env("NEHA_DEPLOYMENT_MODE", "local")
            .env("NEHA_BIND", "127.0.0.1")
            .env("NEHA_WORKERS_DISABLED", "true")
            .stdin(Stdio::null())
            .kill_on_drop(true)
            .output(),
    )
    .await
    .expect("neha serve exits after refusing the Space")
    .expect("neha serve runs");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert_eq!(
        output.status.code(),
        Some(3),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        !stdout.contains("Neha is listening on "),
        "a refused Space stops before it listens:\n{stdout}"
    );
    let line = stderr
        .lines()
        .find(|line| line.starts_with("NEHA_STARTUP_ERROR "))
        .unwrap_or_else(|| panic!("no startup diagnostic in stderr:\n{stderr}"));
    let diagnostic: Value =
        serde_json::from_str(&line["NEHA_STARTUP_ERROR ".len()..]).expect("one JSON diagnostic");
    assert_eq!(diagnostic["code"], json!("space_store_refused"), "{stderr}");
    assert_eq!(diagnostic["space_id"], json!(space_id), "{stderr}");
    let reason = diagnostic["reason"]
        .as_str()
        .expect("the structured refusal reason");
    assert!(
        reason.contains("projection rebuild"),
        "the store's refusal reason is forwarded: {reason}"
    );
    assert_eq!(
        diagnostic.as_object().expect("the diagnostic object").len(),
        3,
        "only the structured fields are emitted: {diagnostic}"
    );
}

#[cfg(feature = "postgres")]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hosted_setup_join_uses_separate_email_and_display_name_flags() {
    let Some(pg) = crate::pg_fixture::StandalonePg::new().await else {
        eprintln!("skipping Standalone PostgreSQL test: NEHA_TEST_DATABASE_URL is not set");
        return;
    };
    let directory = tempfile::tempdir().expect("a temporary home");
    let home = directory.path().join("home");
    let credential = directory.path().join("credential.json");
    // A real server has a per-user configuration directory; the `stdio`
    // credential fence fails closed when the standard locations cannot be
    // resolved, so name them inside the temporary home.
    let user = directory.path().join("user");
    std::fs::create_dir_all(&user).expect("the user configuration directory");
    let (public_port, public_listeners) = bind_loopback_listeners().await;
    let mut child = Command::new(BIN)
        .args(["serve", "--port", "0"])
        .env_clear()
        .env("NEHA_HOME", &home)
        .env("HOME", &user)
        .env("XDG_CONFIG_HOME", &user)
        .env("NEHA_DEPLOYMENT_MODE", "standalone")
        .env("NEHA_DATABASE_URL", &pg.runtime_url)
        .env("NEHA_PG_INIT_DATABASE_URL", &pg.owner_url)
        .env("NEHA_PG_RUNTIME_ROLE", &pg.role)
        .env("NEHA_BIND", "127.0.0.1")
        .env("NEHA_PUBLIC_URL", format!("http://localhost:{public_port}"))
        .env("NEHA_LOG", "info")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("neha serve starts");
    // Drain the server's log so its stderr pipe never blocks the process.
    let server_errors = child.stderr.take().expect("the server stderr");
    tokio::spawn(async move {
        let mut reader = BufReader::new(server_errors).lines();
        while reader.next_line().await.ok().flatten().is_some() {}
    });
    let mut lines = BufReader::new(child.stdout.take().expect("the server stdout")).lines();
    let (backend_addr, setup) = tokio::time::timeout(Duration::from_secs(10), async {
        let mut backend_addr = None;
        let mut setup = None;
        while let Some(line) = lines.next_line().await.expect("a server line") {
            if let Some(addr) = line.strip_prefix("Neha is listening on http://") {
                backend_addr = Some(
                    addr.trim()
                        .parse::<SocketAddr>()
                        .expect("a listening socket address"),
                );
            }
            if let Some(value) = line.strip_prefix("Setup: ") {
                setup = Some(value.to_owned());
            }
            if backend_addr.is_some() && setup.is_some() {
                break;
            }
        }
        (
            backend_addr.expect("the listening address"),
            setup.expect("the Setup link"),
        )
    })
    .await
    .expect("the Setup link");
    let _forwarder = LoopbackForwarder::start(public_listeners, backend_addr);
    let setup_url = reqwest::Url::parse(&setup).unwrap();
    let config: Value = reqwest::Client::new()
        .get(format!(
            "{}/api/host/config",
            setup_url.origin().ascii_serialization()
        ))
        .send()
        .await
        .expect("the Hosted configuration")
        .json()
        .await
        .expect("the Hosted configuration JSON");
    assert_eq!(config["require_email"], json!(true));
    assert_eq!(config["address_mode"], json!("single_origin"));
    let join = Command::new(BIN)
        .args([
            "join",
            &setup,
            "--email",
            "owner@example.com",
            "--name",
            "Hosted Owner",
        ])
        .env_clear()
        .env("NEHA_HOME", &home)
        .env("NEHA_CREDENTIAL", &credential)
        .env("NEHA_PASSWORD", PASSWORD)
        .output()
        .await
        .expect("neha join runs");
    assert!(
        join.status.success(),
        "Hosted join failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&join.stdout),
        String::from_utf8_lossy(&join.stderr)
    );
    let whoami = Command::new(BIN)
        .args(["whoami"])
        .env_clear()
        .env("NEHA_HOME", &home)
        .env("NEHA_CREDENTIAL", &credential)
        .output()
        .await
        .expect("neha whoami runs");
    assert!(whoami.status.success(), "{whoami:?}");
    let stdout = String::from_utf8_lossy(&whoami.stdout);
    assert!(stdout.contains("Account: Hosted Owner"), "{stdout}");
    assert!(stdout.contains("owner@example.com"), "{stdout}");
    child.kill().await.expect("the test server stops");
    let _ = child.wait().await;
    pg.cleanup().await;
}

#[tokio::test]
async fn the_retired_master_key_environment_is_not_read() {
    let directory = tempfile::tempdir().expect("a temporary home");
    let mut child = Command::new(BIN)
        .args(["serve", "--port", "0"])
        .env_clear()
        .env("NEHA_HOME", directory.path())
        .env("NEHA_DEPLOYMENT_MODE", "local")
        .env("NEHA_MASTER_KEY", "not-a-key")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .expect("neha serve starts");
    let mut lines = BufReader::new(child.stdout.take().expect("the server stdout")).lines();
    let setup = tokio::time::timeout(Duration::from_secs(10), async {
        loop {
            let line = lines
                .next_line()
                .await
                .expect("a server line")
                .expect("server output");
            if let Some(setup) = line.strip_prefix("Setup: ") {
                break setup.to_owned();
            }
        }
    })
    .await
    .expect("the unified runtime prints Setup");
    assert!(setup.contains("/setup#"), "{setup}");
    child.kill().await.expect("the test server stops");
}

#[tokio::test]
async fn local_space_without_hosted_sandbox_offers_primary_bot_after_localhost_ticket_pairing() {
    let mut space = start_no_hosted_local_space().await;
    let address = &space.address;
    let origin = &space.origin;
    let session_token = &space.session_token;

    // A bare `127.0.0.1` Host on the SingleOrigin Local listener redirects
    // instead of issuing a ticket, which is why Desktop must address `origin`.
    let redirected = reqwest::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .expect("a raw loopback client")
        .post(format!("{address}/api/computer/ticket"))
        .bearer_auth(session_token)
        .send()
        .await
        .expect("a bare loopback ticket request");
    assert_eq!(redirected.status(), reqwest::StatusCode::TEMPORARY_REDIRECT);

    let mut socket = open_space_socket(origin, session_token).await;

    // A Local Space with no Hosted sandbox records this machine as the Owner's
    // default Local Computer, so Neha's Chat is usable before any daemon pairs.
    let bots = list_bots(&mut socket).await;
    assert_eq!(
        bots.len(),
        1,
        "a Local Space without a Hosted sandbox still offers Neha on this machine"
    );
    assert_eq!(bots[0]["name"], json!("Neha"));
    assert_eq!(bots[0]["primary"], json!(true));
    let default_computer: neha::id::Id =
        serde_json::from_value(bots[0]["computer"].clone()).expect("the Bot's Computer id");

    // Request and redeem a local ticket against the canonical `*.localhost`
    // origin through the real CLI helpers.
    let ticket = neha_app::client::request_ticket(origin, session_token)
        .await
        .expect("request_ticket succeeds against *.localhost");
    let paired =
        neha_app::client::pair_with_ticket(origin, &ticket, "test-machine", &pairing_workspace())
            .await
            .expect("pair_with_ticket succeeds against *.localhost");

    // The ticket attached the daemon to the Computer Neha already lives on,
    // instead of recording a second one and leaving Neha behind.
    assert_eq!(
        paired.computer,
        default_computer.to_string(),
        "the local ticket pairs the machine the default Neha lives on"
    );
    let bots = list_bots(&mut socket).await;
    assert_eq!(bots.len(), 1, "pairing must not record a second Bot");
    assert_eq!(bots[0]["name"], json!("Neha"));
    assert_eq!(bots[0]["primary"], json!(true));
    assert_eq!(bots[0]["computer"], json!(paired.computer));

    // A second ticket resumes the same default Computer and retires the first
    // credential, so re-pairing never strands Neha on an older record.
    let second_ticket = neha_app::client::request_ticket(origin, session_token)
        .await
        .expect("a second ticket is issued");
    let repaired = neha_app::client::pair_with_ticket(
        origin,
        &second_ticket,
        "test-machine",
        &pairing_workspace(),
    )
    .await
    .expect("the second pairing succeeds");
    assert_eq!(
        repaired.computer, paired.computer,
        "a second ticket resumes the same default Computer"
    );
    let bots = list_bots(&mut socket).await;
    assert_eq!(bots.len(), 1, "re-pairing must not record a second Bot");
    assert_eq!(bots[0]["computer"], json!(repaired.computer));

    // The Computer daemon WebSocket also dials `*.localhost` over loopback.
    let computer_ws_url = format!(
        "{}/api/computer/socket",
        origin.replacen("http://", "ws://", 1)
    );
    let mut replaced_request = computer_ws_url
        .clone()
        .into_client_request()
        .expect("a replaced Computer socket request");
    replaced_request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", paired.credential)
            .parse()
            .expect("a replaced Computer Bearer header"),
    );
    assert!(
        neha_computer::daemon::connect_websocket(replaced_request, None, true)
            .await
            .is_err(),
        "a replaced credential is refused"
    );
    let mut computer_request = computer_ws_url
        .into_client_request()
        .expect("a Computer socket request");
    computer_request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", repaired.credential)
            .parse()
            .expect("a Computer Bearer header"),
    );
    let (mut computer_socket, _) =
        neha_computer::daemon::connect_websocket(computer_request, None, true)
            .await
            .expect("the Computer channel connects to *.localhost via loopback");
    let _ = computer_socket.close(None).await;
    let _ = socket.close(None).await;
    space.child.kill().await.expect("the test server stops");
}

#[tokio::test]
async fn a_local_ticket_first_records_one_default_computer() {
    let mut space = start_no_hosted_local_space().await;
    let origin = &space.origin;
    let session_token = &space.session_token;

    // The ticket lands before any app socket. The pairing itself offers Neha,
    // and it marks this machine as the Owner's default Local Computer.
    let ticket = neha_app::client::request_ticket(origin, session_token)
        .await
        .expect("request_ticket succeeds against *.localhost");
    let paired =
        neha_app::client::pair_with_ticket(origin, &ticket, "test-machine", &pairing_workspace())
            .await
            .expect("pair_with_ticket succeeds against *.localhost");

    let mut socket = open_space_socket(origin, session_token).await;
    let bots = list_bots(&mut socket).await;
    assert_eq!(bots.len(), 1, "the first local ticket still offers Neha");
    assert_eq!(bots[0]["computer"], json!(paired.computer));

    // A second ticket resumes the same record instead of stranding Neha on an
    // older Computer, and the first credential stops working.
    let second_ticket = neha_app::client::request_ticket(origin, session_token)
        .await
        .expect("a second ticket is issued");
    let repaired = neha_app::client::pair_with_ticket(
        origin,
        &second_ticket,
        "test-machine",
        &pairing_workspace(),
    )
    .await
    .expect("the second pairing succeeds");
    assert_eq!(
        repaired.computer, paired.computer,
        "a second ticket resumes the same default Computer"
    );
    let bots = list_bots(&mut socket).await;
    assert_eq!(bots.len(), 1, "re-pairing must not record a second Bot");
    assert_eq!(bots[0]["computer"], json!(repaired.computer));

    let computer_ws_url = format!(
        "{}/api/computer/socket",
        origin.replacen("http://", "ws://", 1)
    );
    let mut replaced_request = computer_ws_url
        .clone()
        .into_client_request()
        .expect("a replaced Computer socket request");
    replaced_request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", paired.credential)
            .parse()
            .expect("a replaced Computer Bearer header"),
    );
    assert!(
        neha_computer::daemon::connect_websocket(replaced_request, None, true)
            .await
            .is_err(),
        "the replaced credential is refused"
    );
    let mut computer_request = computer_ws_url
        .into_client_request()
        .expect("a Computer socket request");
    computer_request.headers_mut().insert(
        "authorization",
        format!("Bearer {}", repaired.credential)
            .parse()
            .expect("a Computer Bearer header"),
    );
    let (mut computer_socket, _) =
        neha_computer::daemon::connect_websocket(computer_request, None, true)
            .await
            .expect("the Computer channel connects to *.localhost via loopback");
    let _ = computer_socket.close(None).await;
    let _ = socket.close(None).await;
    space.child.kill().await.expect("the test server stops");
}

#[tokio::test]
async fn deployment_doctor_and_setup_url_guide_lifecycle_and_reuse_token_across_restarts() {
    let directory = tempfile::tempdir().expect("a temporary home");
    let user = directory.path().join("user");
    std::fs::create_dir_all(&user).expect("the user config directory");

    let spawn_serve = || {
        Command::new(BIN)
            .args(["serve", "--port", "0"])
            .env_clear()
            .env("NEHA_HOME", directory.path())
            .env("HOME", &user)
            .env("XDG_CONFIG_HOME", &user)
            .env("LOCALAPPDATA", &user)
            .env("APPDATA", &user)
            .env("NEHA_DEPLOYMENT_MODE", "local")
            .env("NEHA_BIND", "127.0.0.1")
            .env("NEHA_WORKERS_DISABLED", "true")
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            .spawn()
            .expect("neha serve starts")
    };

    async fn read_setup_line(child: &mut tokio::process::Child) -> (String, String) {
        let stderr = child.stderr.take().expect("stderr");
        tokio::spawn(async move {
            let mut reader = BufReader::new(stderr).lines();
            while reader.next_line().await.ok().flatten().is_some() {}
        });
        let mut lines = BufReader::new(child.stdout.take().expect("stdout")).lines();
        let found = tokio::time::timeout(Duration::from_secs(10), async {
            let mut address = None;
            let mut setup = None;
            while let Ok(Some(line)) = lines.next_line().await {
                if let Some(found) = line.strip_prefix("Neha is listening on ") {
                    address = Some(found.to_owned());
                } else if let Some(found) = line.strip_prefix("Setup: ") {
                    setup = Some(found.to_owned());
                }
                if let (Some(address), Some(setup)) = (&address, &setup) {
                    return (address.clone(), setup.clone());
                }
            }
            panic!("neha serve exited before printing Setup");
        })
        .await
        .expect("neha serve becomes ready");
        tokio::spawn(async move { while lines.next_line().await.ok().flatten().is_some() {} });
        found
    }

    // First start: verify doctor reports awaiting_setup (exit 0) and setup-url matches.
    let mut first = spawn_serve();
    let (first_address, first_setup) = read_setup_line(&mut first).await;
    let first_token = reqwest::Url::parse(&first_setup)
        .expect("first setup URL")
        .fragment()
        .expect("first setup token")
        .to_owned();

    let doctor_pre = Command::new(BIN)
        .args([
            "deployment",
            "doctor",
            "--json",
            "--data",
            directory.path().to_str().unwrap(),
            "--local-url",
            &first_address,
        ])
        .env_clear()
        .output()
        .await
        .expect("doctor runs before setup");
    assert!(
        doctor_pre.status.success(),
        "awaiting_setup must exit 0:\nstdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&doctor_pre.stdout),
        String::from_utf8_lossy(&doctor_pre.stderr)
    );
    let pre_stdout = String::from_utf8_lossy(&doctor_pre.stdout);
    assert!(
        !pre_stdout.contains(&first_token),
        "neha deployment doctor must never leak the raw setup token"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(directory.path().join("host/setup-token"))
            .expect("host/setup-token metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "host/setup-token must have mode 0600");
    }
    let pre_json: Value =
        serde_json::from_slice(&doctor_pre.stdout).expect("doctor pre-setup JSON");
    assert_eq!(pre_json["phase"], json!("awaiting_setup"));
    assert_eq!(pre_json["healthy"], json!(true));
    assert_eq!(pre_json["initialized"], json!(false));
    let next_actions = pre_json["next_actions"]
        .as_array()
        .expect("next_actions array");
    assert!(next_actions.iter().any(|action| {
        action["actor"] == json!("human")
            && action["stop_and_handoff"] == json!(true)
            && action["command"] == json!("neha deployment setup-url")
    }));

    let setup_url_out = Command::new(BIN)
        .args([
            "deployment",
            "setup-url",
            "--json",
            "--data",
            directory.path().to_str().unwrap(),
            "--origin",
            &first_address,
        ])
        .env_clear()
        .output()
        .await
        .expect("setup-url runs");
    assert!(setup_url_out.status.success());
    let setup_url_json: Value =
        serde_json::from_slice(&setup_url_out.stdout).expect("setup-url JSON");
    assert_eq!(setup_url_json["status"], json!("awaiting_setup"));
    assert_eq!(setup_url_json["rotated"], json!(false));
    assert_eq!(
        setup_url_json["setup_url"],
        json!(format!("{first_address}/setup#{first_token}"))
    );

    // Restart before setup: the unexpired token must be reused, not invalidated.
    first.kill().await.expect("first server stops");
    let _ = first.wait().await;

    let mut second = spawn_serve();
    let (second_address, second_setup) = read_setup_line(&mut second).await;
    let second_token = reqwest::Url::parse(&second_setup)
        .expect("second setup URL")
        .fragment()
        .expect("second setup token")
        .to_owned();
    assert_eq!(
        second_token, first_token,
        "restarting before setup must reuse the active unexpired setup token"
    );

    // Explicit --rotate replaces the token and the rotated token completes setup.
    let rotated_out = Command::new(BIN)
        .args([
            "deployment",
            "setup-url",
            "--json",
            "--rotate",
            "--data",
            directory.path().to_str().unwrap(),
            "--origin",
            &second_address,
        ])
        .env_clear()
        .output()
        .await
        .expect("setup-url --rotate runs");
    assert!(rotated_out.status.success());
    let rotated_json: Value =
        serde_json::from_slice(&rotated_out.stdout).expect("rotated setup-url JSON");
    assert_eq!(rotated_json["rotated"], json!(true));
    let rotated_url = rotated_json["setup_url"]
        .as_str()
        .expect("rotated setup_url");
    let rotated_token = reqwest::Url::parse(rotated_url)
        .expect("rotated URL")
        .fragment()
        .expect("rotated token")
        .to_owned();
    assert_ne!(rotated_token, first_token);

    let second_origin = reqwest::Url::parse(&second_setup)
        .expect("second setup URL")
        .origin()
        .ascii_serialization();
    let second_host = reqwest::Url::parse(&second_setup)
        .expect("second setup URL")
        .authority()
        .to_owned();
    let client = reqwest::Client::builder()
        .no_proxy()
        .build()
        .expect("loopback HTTP client builds");
    let setup_resp = client
        .post(format!("{second_address}/api/host/setup"))
        .header("host", &second_host)
        .header("origin", &second_origin)
        .json(&json!({
            "token": rotated_token,
            "username": "owner",
            "display_name": "Owner",
            "password": PASSWORD,
        }))
        .send()
        .await
        .expect("setup request succeeds");
    assert!(
        setup_resp.status().is_success(),
        "setup failed with status {}: {}",
        setup_resp.status(),
        setup_resp.text().await.unwrap_or_default()
    );

    // After setup: doctor reports ready and setup-url reports already_initialized.
    let doctor_post = Command::new(BIN)
        .args([
            "deployment",
            "doctor",
            "--json",
            "--data",
            directory.path().to_str().unwrap(),
            "--local-url",
            &second_address,
        ])
        .env_clear()
        .output()
        .await
        .expect("doctor runs after setup");
    assert!(doctor_post.status.success());
    let post_json: Value =
        serde_json::from_slice(&doctor_post.stdout).expect("doctor post-setup JSON");
    assert_eq!(post_json["phase"], json!("ready"));
    assert_eq!(post_json["healthy"], json!(true));
    assert_eq!(post_json["initialized"], json!(true));

    let setup_after = Command::new(BIN)
        .args([
            "deployment",
            "setup-url",
            "--json",
            "--data",
            directory.path().to_str().unwrap(),
            "--origin",
            &second_address,
        ])
        .env_clear()
        .output()
        .await
        .expect("setup-url runs after setup");
    assert!(setup_after.status.success());
    let after_json: Value =
        serde_json::from_slice(&setup_after.stdout).expect("setup-url after JSON");
    assert_eq!(after_json["status"], json!("already_initialized"));

    second.kill().await.expect("second server stops");
    let _ = second.wait().await;

    // Stopped server: doctor exits non-zero with unhealthy phase and agent fix action.
    let doctor_down = Command::new(BIN)
        .args([
            "deployment",
            "doctor",
            "--json",
            "--local-url",
            &second_address,
        ])
        .env_clear()
        .output()
        .await
        .expect("doctor runs against stopped server");
    assert!(!doctor_down.status.success());
    let down_json: Value =
        serde_json::from_slice(&doctor_down.stdout).expect("doctor unhealthy JSON");
    assert_eq!(down_json["phase"], json!("unhealthy"));
    assert_eq!(down_json["healthy"], json!(false));
    assert!(
        down_json["next_actions"]
            .as_array()
            .expect("next_actions")
            .iter()
            .any(|action| action["actor"] == json!("agent"))
    );
}

#[cfg(feature = "postgres")]
use neha_net::test_support::{LoopbackForwarder, bind_loopback_listeners};
