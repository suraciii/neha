//! The real `neha serve` entry point on an empty Local Deployment.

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
        .args(["serve", "--single-origin", "--port", "0"])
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
    let ui = directory.path().join("ui");
    std::fs::create_dir_all(&ui).expect("the client directory");
    std::fs::write(ui.join("index.html"), "<!doctype html><title>Neha</title>")
        .expect("the client entry point");
    let output = Command::new(BIN)
        .args(["serve", "--single-origin", "--port", "0"])
        .env_clear()
        .env("NEHA_HOME", directory.path())
        .env("NEHA_UI_DIR", &ui)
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
