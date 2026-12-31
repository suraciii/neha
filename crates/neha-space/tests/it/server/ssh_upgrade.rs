//! SSH-to-Local upgrades through the real Space service.
//!
//! Every test runs a real Space, an in-process SSH server on loopback, and a
//! fake release HTTP server, so the job's probe, download, install, pair, and
//! wait steps run real commands inside the test's temporary root without a
//! network.

use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use flate2::Compression;
use flate2::write::GzEncoder;
use neha::clock::{Clock as _, ManualClock};
use neha::surface::{ComputerSshCreate, SshAuthInput};
use neha_space::test_support::server::{
    close, server_for_test, ssh_upgrades_running_for_test, start_with_clock,
};
use neha_space::test_support::ssh::{ExecAnswer, ExecHook, MockHooks, MockSshServer};

use super::*;

/// The credential the fake release script generates for the new Local
/// Computer. A valid 32-byte URL-safe base64 secret.
fn fake_credential() -> String {
    URL_SAFE_NO_PAD.encode([0x5a_u8; 32])
}

/// The architecture the mock host's `uname -m` reports for this machine.
fn host_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "aarch64",
        _ => "x86_64",
    }
}

/// The archive name the Space asks the release server for.
fn archive_name() -> String {
    format!(
        "neha-v{}-linux-{}.tar.gz",
        env!("CARGO_PKG_VERSION"),
        host_arch()
    )
}

/// Returns the lowercase hex SHA-256 of some bytes.
fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest as _, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// Packs one `neha` script as a gzip-compressed tar archive.
fn release_archive(script: &str) -> Vec<u8> {
    let mut encoder = GzEncoder::new(Vec::new(), Compression::default());
    {
        let mut builder = tar::Builder::new(&mut encoder);
        let mut header = tar::Header::new_gnu();
        header.set_size(script.len() as u64);
        header.set_mode(0o755);
        header.set_mtime(0);
        header.set_cksum();
        builder
            .append_data(&mut header, "neha", script.as_bytes())
            .unwrap();
        builder.finish().unwrap();
    }
    encoder.finish().unwrap()
}

/// Starts a loopback HTTP server serving one fake release archive and its
/// `.sha256` file.
///
/// With `tamper_checksum`, the checksum file names a digest that does not
/// match the archive; otherwise it is the archive's real digest.
async fn serve_release(
    script: &str,
    tamper_checksum: bool,
) -> (String, tokio::task::JoinHandle<()>) {
    let archive = release_archive(script);
    let name = archive_name();
    let digest = if tamper_checksum {
        sha256_hex(b"a different archive")
    } else {
        sha256_hex(&archive)
    };
    let checksum_text = format!("{digest}  {name}\n");
    let archive_route = format!("/{name}");
    let checksum_route = format!("/{name}.sha256");
    let router = Router::new()
        .route(
            &archive_route,
            get(move || {
                let archive = archive.clone();
                async move { archive }
            }),
        )
        .route(
            &checksum_route,
            get(move || {
                let checksum_text = checksum_text.clone();
                async move { checksum_text }
            }),
        );
    let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0))
        .await
        .expect("a release listener");
    let address = listener.local_addr().expect("a bound release address");
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    (format!("http://{address}"), task)
}

/// The fake `neha` binary the release archive installs.
///
/// It behaves like `neha computer pair --space <url> --connect-stdin
/// --install-service --yes`: it reads the one-time token from stdin, refuses to
/// find it in its own arguments or environment, redeems it for a Local
/// Computer, records the answer under the mock home, and writes a fake user
/// service. With `fail_after_pairing`, it exits non-zero after the Space
/// already recorded the Computer, as a failed service install would.
fn pair_script(credential: &str, fail_after_pairing: bool) -> String {
    let ending = if fail_after_pairing {
        r#"printf '%s' "$response" > "$HOME/.fake-neha-pair"
echo 'the user service could not be installed' >&2
exit 3
"#
    } else {
        r#"printf '%s' "$response" > "$HOME/.fake-neha-pair"
mkdir -p "$HOME/.config/systemd/user"
printf 'installed\n' > "$HOME/.config/systemd/user/neha-computer.service"
echo 'paired'
"#
    };
    format!(
        r#"#!/bin/sh
set -eu
token=$(cat)
[ ${{#token}} -eq 43 ] || {{ echo 'the pairing token was not on stdin' >&2; exit 41; }}
case " $* " in *"$token"*) echo 'the pairing token reached the arguments' >&2; exit 42;; esac
if env | grep -qF -- "$token"; then echo 'the pairing token reached the environment' >&2; exit 43; fi
space=''
previous=''
for argument in "$@"; do
  if [ "$previous" = '--space' ]; then space="$argument"; fi
  previous="$argument"
done
[ -n "$space" ] || {{ echo 'the pair command named no Space' >&2; exit 44; }}
case " $* " in *"--connect-stdin"*) ;; *) echo 'the pair command did not ask for stdin' >&2; exit 45;; esac
case " $* " in *"--install-service"*) ;; *) echo 'the pair command did not install the service' >&2; exit 47;; esac
body=$(printf '{{"token":"%s","request_id":"upgrade-test","credential":"%s"}}' "$token" "{credential}")
response=$(printf '%s' "$body" | curl -fsSL -X POST -H 'Content-Type: application/json' --data-binary @- "$space/api/computer/pair-token") || {{ echo 'the pairing request failed' >&2; exit 46; }}
{ending}"#,
        credential = credential,
        ending = ending,
    )
}

/// A mock host that answers the lingering check as an enabled account.
async fn mock_server() -> MockSshServer {
    let hook: ExecHook = Arc::new(|command| {
        command
            .contains("loginctl")
            .then(|| ExecAnswer::ok("Linger=yes\n"))
    });
    MockSshServer::start_with(MockHooks {
        exec_hook: Some(hook),
        ..MockHooks::default()
    })
    .await
}

/// Creates one SSH Computer pointing at the mock server.
async fn add_ssh_computer(
    socket: &mut Socket,
    server: &MockSshServer,
    name: &str,
    read_only: bool,
) -> Id {
    let created = command(
        socket,
        Id::new(),
        CommandCall::ComputerSshCreate(ComputerSshCreate {
            name: name.to_owned(),
            host: "127.0.0.1".to_owned(),
            port: server.port(),
            username: "tester".to_owned(),
            auth: SshAuthInput::Password {
                password: server.password().to_owned(),
            },
            host_key_fingerprint: server.fingerprint().to_owned(),
            working_dir: None,
            sharing: ComputerSharing::Shared,
            read_only,
        }),
    )
    .await;
    serde_json::from_value(created["id"].clone()).expect("a Computer identifier")
}

/// Starts one upgrade over HTTP.
async fn post_upgrade(
    running: &Running,
    token: &str,
    computer: Id,
    body: Value,
) -> reqwest::Response {
    http_client()
        .post(format!(
            "{}/api/computers/{computer}/ssh-upgrade",
            running.url()
        ))
        .bearer_auth(token)
        .json(&body)
        .send()
        .await
        .unwrap()
}

/// Reads one upgrade job's status over HTTP.
async fn get_upgrade(running: &Running, token: &str, computer: Id, job: Id) -> reqwest::Response {
    http_client()
        .get(format!(
            "{}/api/computers/{computer}/ssh-upgrade/{job}",
            running.url()
        ))
        .bearer_auth(token)
        .send()
        .await
        .unwrap()
}

/// Starts a Space backed by a controllable test clock.
async fn running_with_clock(clock: Arc<ManualClock>) -> (tempfile::TempDir, Running, String) {
    let dir = tempfile::tempdir().unwrap();
    let running = start_with_clock(
        test_home(dir.path()),
        0,
        Arc::clone(&clock) as Arc<dyn neha::clock::Clock>,
    )
    .await
    .unwrap();
    (dir, running, String::new())
}

/// Polls one upgrade job until it ends and returns its final status.
async fn wait_for_job(running: &Running, token: &str, computer: Id, job: Id) -> Value {
    wait_for_job_inner(running, token, computer, job, None).await
}

/// Polls one upgrade job until it ends, advancing `clock` past the pairing
/// redeem grace window as soon as the job enters it.
async fn wait_for_job_with_clock(
    running: &Running,
    token: &str,
    computer: Id,
    job: Id,
    clock: &ManualClock,
) -> Value {
    wait_for_job_inner(running, token, computer, job, Some(clock)).await
}

async fn wait_for_job_inner(
    running: &Running,
    token: &str,
    computer: Id,
    job: Id,
    clock: Option<&ManualClock>,
) -> Value {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(40);
    loop {
        let response = get_upgrade(running, token, computer, job).await;
        assert_eq!(response.status(), reqwest::StatusCode::OK);
        let status: Value = response.json().await.unwrap();
        if status["state"] != json!("running") {
            return status;
        }
        if let Some(clock) = clock
            && status["step"] == json!("pair")
            && let Some(next) = clock.next_monotonic_deadline()
            && next.saturating_duration_since(clock.monotonic_now()) <= Duration::from_millis(250)
        {
            clock.advance(Duration::from_secs(3));
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the upgrade job did not finish: {status}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Waits until the fake pair script recorded the new Local Computer.
async fn wait_for_recorded_computer(server: &MockSshServer) -> Id {
    let path = server.root().join(".fake-neha-pair");
    let deadline = tokio::time::Instant::now() + Duration::from_secs(30);
    loop {
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(body) = serde_json::from_str::<Value>(&text)
            && let Some(id) = body["computer"].as_str()
            && let Ok(id) = id.parse::<Id>()
        {
            return id;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the fake pair script never recorded a Computer"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// Returns the ids of every Computer in one list answer.
fn listed_ids(listed: &Value) -> Vec<Id> {
    listed
        .as_array()
        .expect("a Computer list")
        .iter()
        .filter_map(|view| view["id"].as_str()?.parse::<Id>().ok())
        .collect()
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ssh_upgrade_installs_pairs_and_keeps_the_ssh_computer() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let server = mock_server().await;
    let computer = add_ssh_computer(&mut socket, &server, "Build Box", false).await;
    let credential = fake_credential();
    let script = pair_script(&credential, false);
    let (base, release_task) = serve_release(&script, false).await;

    let response = post_upgrade(
        &running,
        &token,
        computer,
        json!({"confirm": true, "release_base": format!("{base}/")}),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
    let started: Value = response.json().await.unwrap();
    let job: Id = serde_json::from_value(started["job"].clone()).unwrap();

    // The remote fake `neha` redeemed the token and recorded the Computer it
    // was given; connect a fake daemon for it so the wait step sees it online.
    let local = wait_for_recorded_computer(&server).await;
    let mut device = connect_computer(&running, &credential, local).await;
    let status = wait_for_job(&running, &token, computer, job).await;
    assert_eq!(status["state"], "succeeded", "{status}");
    assert_eq!(status["step"], "done", "{status}");
    assert_eq!(
        status["completed"],
        json!(["probe", "download", "install", "pair", "wait"]),
        "{status}"
    );
    assert_eq!(status["computer"], json!(local), "{status}");
    assert!(status.get("error").is_none(), "{status}");
    assert!(status.get("manual_command").is_none(), "{status}");

    // The installed binary is the verified release's, and the fake user
    // service was written. The staging directory was removed.
    let installed = server.root().join(".local/bin/neha");
    assert_eq!(
        std::fs::read_to_string(&installed).unwrap_or_default(),
        script,
        "the release's binary was installed under ~/.local/bin"
    );
    assert!(
        server
            .root()
            .join(".config/systemd/user/neha-computer.service")
            .is_file(),
        "the fake pairing installed the user service"
    );
    assert!(
        !server
            .root()
            .join(format!(".cache/neha-upgrade-{job}"))
            .exists(),
        "the staging directory was cleaned up"
    );

    // The pairing token went over stdin only, and the pairing command names
    // this Space's listener with --connect-stdin, --install-service, and --yes.
    let commands = server.commands();
    let pair_command = commands
        .iter()
        .find(|command| command.contains("computer pair"))
        .unwrap_or_else(|| panic!("no pair command in {commands:?}"));
    assert!(pair_command.contains("--connect-stdin"), "{pair_command}");
    assert!(pair_command.contains("--install-service"), "{pair_command}");
    assert!(pair_command.contains("--yes"), "{pair_command}");
    assert!(pair_command.contains(&running.url()), "{pair_command}");
    assert!(
        !pair_command.contains(&credential),
        "the credential must not reach argv: {pair_command}"
    );

    // Both Computers are listed: the original SSH Computer is kept, and the
    // new Local Computer carries the SSH Computer's name.
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let views = listed.as_array().unwrap();
    assert!(
        views
            .iter()
            .any(|view| view["id"] == json!(computer) && view["kind"] == json!("ssh")),
        "the original SSH Computer was kept: {listed}"
    );
    let local_view = views
        .iter()
        .find(|view| view["id"] == json!(local))
        .unwrap_or_else(|| panic!("the new Local Computer is listed: {listed}"));
    assert_eq!(local_view["kind"], json!("local"));
    assert_eq!(local_view["name"], json!("Build Box"));

    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    release_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upgrade_without_lingering_reports_the_service_will_stop() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let hook: ExecHook = Arc::new(|command| {
        command
            .contains("loginctl")
            .then(|| ExecAnswer::ok("Linger=no\n"))
    });
    let server = MockSshServer::start_with(MockHooks {
        exec_hook: Some(hook),
        ..MockHooks::default()
    })
    .await;
    let computer = add_ssh_computer(&mut socket, &server, "Build Box", false).await;
    let credential = fake_credential();
    let script = pair_script(&credential, false);
    let (base, release_task) = serve_release(&script, false).await;

    let response = post_upgrade(
        &running,
        &token,
        computer,
        json!({"confirm": true, "release_base": base}),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
    let started: Value = response.json().await.unwrap();
    let job: Id = serde_json::from_value(started["job"].clone()).unwrap();
    let status = wait_for_job(&running, &token, computer, job).await;

    assert_eq!(status["state"], "failed", "{status}");
    assert_eq!(status["step"], "pair", "{status}");
    let error = status["error"].as_str().unwrap_or_default();
    assert!(
        error.contains("lingering") && error.contains("Local Computer"),
        "the failure names the pairing and the lingering problem: {error}"
    );
    assert!(
        status["computer"].is_string(),
        "the recorded Local Computer is named so the owner can finish by hand: {status}"
    );
    let manual = status["manual_command"]
        .as_str()
        .expect("a manual fallback");
    assert!(manual.contains("loginctl enable-linger"), "{manual}");
    assert!(manual.contains("was created"), "{manual}");

    // The SSH Computer is kept and the Local Computer exists.
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    let views = listed.as_array().unwrap();
    assert!(
        views
            .iter()
            .any(|view| view["id"] == json!(computer) && view["kind"] == json!("ssh")),
        "{listed}"
    );
    assert!(
        views.iter().any(|view| view["kind"] == json!("local")),
        "{listed}"
    );

    release_task.abort();
    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tampered_release_checksum_stops_before_install_and_pairing() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let server = mock_server().await;
    let computer = add_ssh_computer(&mut socket, &server, "Build Box", false).await;
    let script = pair_script(&fake_credential(), false);
    let (base, release_task) = serve_release(&script, true).await;

    let response = post_upgrade(
        &running,
        &token,
        computer,
        json!({"confirm": true, "release_base": base}),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
    let started: Value = response.json().await.unwrap();
    let job: Id = serde_json::from_value(started["job"].clone()).unwrap();
    let status = wait_for_job(&running, &token, computer, job).await;

    assert_eq!(status["state"], "failed", "{status}");
    assert_eq!(status["step"], "download", "{status}");
    assert_eq!(status["completed"], json!(["probe"]), "{status}");
    assert!(status.get("computer").is_none(), "{status}");
    let error = status["error"].as_str().expect("a scrubbed error");
    assert!(
        error.contains("SHA-256") || error.to_lowercase().contains("checksum"),
        "the error names the checksum mismatch: {error}"
    );
    assert!(error.contains("does not match"), "{error}");
    let manual = status["manual_command"]
        .as_str()
        .expect("a manual fallback");
    assert!(manual.contains("Add another computer"), "{manual}");
    assert!(manual.contains(&archive_name()), "{manual}");

    // Nothing was installed, no service was written, and no pairing reached
    // the Space; the original SSH Computer is still listed.
    assert!(!server.root().join(".local/bin/neha").exists());
    assert!(!server.root().join(".fake-neha-pair").exists());
    assert!(
        !server
            .root()
            .join(".config/systemd/user/neha-computer.service")
            .exists()
    );
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert!(
        !listed
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view["kind"] == json!("local")),
        "a failed verification paired nothing: {listed}"
    );
    assert!(listed_ids(&listed).contains(&computer));

    socket.close(None).await.unwrap();
    release_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_read_only_ssh_computer_is_refused_before_dialing() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let server = mock_server().await;
    let computer = add_ssh_computer(&mut socket, &server, "Build Box", true).await;
    let connections = server.connections();

    let response = post_upgrade(&running, &token, computer, json!({"confirm": true})).await;

    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let body: Value = response.json().await.unwrap();
    assert_eq!(body["code"], json!("invalid_argument"));
    assert!(
        body["message"]
            .as_str()
            .unwrap_or_default()
            .contains("read-only"),
        "{body}"
    );
    assert_eq!(
        server.connections(),
        connections,
        "the refusal never dialed the SSH host"
    );
    assert_eq!(
        ssh_upgrades_running_for_test(server_for_test(&running)),
        0,
        "no job was started"
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_non_linux_host_is_refused_with_its_operating_system() {
    let hook: ExecHook =
        Arc::new(|command| (command.trim() == "uname -s").then(|| ExecAnswer::ok("Darwin\n")));
    let server = MockSshServer::start_with(MockHooks {
        exec_hook: Some(hook),
        ..MockHooks::default()
    })
    .await;
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let computer = add_ssh_computer(&mut socket, &server, "Build Box", false).await;

    let response = post_upgrade(&running, &token, computer, json!({"confirm": true})).await;
    assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
    let started: Value = response.json().await.unwrap();
    let job: Id = serde_json::from_value(started["job"].clone()).unwrap();
    let status = wait_for_job(&running, &token, computer, job).await;

    assert_eq!(status["state"], "failed", "{status}");
    assert_eq!(status["step"], "probe", "{status}");
    assert_eq!(status["completed"], json!([]), "{status}");
    let error = status["error"].as_str().expect("an error");
    assert!(error.contains("Darwin"), "{error}");
    assert!(error.contains("Linux"), "{error}");
    assert!(
        status["manual_command"]
            .as_str()
            .is_some_and(|manual| !manual.is_empty()),
        "{status}"
    );

    // No release was fetched and nothing was installed; the SSH Computer stays.
    assert!(!server.root().join(".local/bin/neha").exists());
    assert!(!server.root().join(".cache").exists());
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert!(listed_ids(&listed).contains(&computer));
    assert!(
        !listed
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view["kind"] == json!("local"))
    );

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unsupported_architecture_is_refused_with_its_name() {
    let hook: ExecHook = Arc::new(|command| match command.trim() {
        "uname -s" => Some(ExecAnswer::ok("Linux\n")),
        "uname -m" => Some(ExecAnswer::ok("mips64\n")),
        _ => None,
    });
    let server = MockSshServer::start_with(MockHooks {
        exec_hook: Some(hook),
        ..MockHooks::default()
    })
    .await;
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let computer = add_ssh_computer(&mut socket, &server, "Build Box", false).await;

    let response = post_upgrade(&running, &token, computer, json!({"confirm": true})).await;
    assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
    let started: Value = response.json().await.unwrap();
    let job: Id = serde_json::from_value(started["job"].clone()).unwrap();
    let status = wait_for_job(&running, &token, computer, job).await;

    assert_eq!(status["state"], "failed", "{status}");
    assert_eq!(status["step"], "probe", "{status}");
    assert_eq!(status["completed"], json!([]), "{status}");
    let error = status["error"].as_str().expect("an error");
    assert!(error.contains("mips64"), "{error}");
    assert!(error.contains("not supported"), "{error}");
    assert!(!server.root().join(".local/bin/neha").exists());

    socket.close(None).await.unwrap();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_pairing_returns_a_manual_fallback_and_keeps_the_ssh_computer() {
    let clock = Arc::new(ManualClock::default());
    let (_dir, running, invite) = running_with_clock(Arc::clone(&clock)).await;
    let (mut socket, token) = admin(&running, &invite).await;
    let server = mock_server().await;
    let computer = add_ssh_computer(&mut socket, &server, "Build Box", false).await;
    // The installed binary exits before it pairs; the SSH Computer must stay.
    let script = "#!/bin/sh\necho 'pairing is unavailable' >&2\nexit 2\n".to_owned();
    let (base, release_task) = serve_release(&script, false).await;

    let response = post_upgrade(
        &running,
        &token,
        computer,
        json!({"confirm": true, "release_base": base}),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
    let started: Value = response.json().await.unwrap();
    let job: Id = serde_json::from_value(started["job"].clone()).unwrap();
    let status = wait_for_job_with_clock(&running, &token, computer, job, &clock).await;

    assert_eq!(status["state"], "failed", "{status}");
    assert_eq!(status["step"], "pair", "{status}");
    assert_eq!(
        status["completed"],
        json!(["probe", "download", "install"]),
        "{status}"
    );
    assert!(status.get("computer").is_none(), "{status}");
    let error = status["error"].as_str().expect("an error");
    assert!(error.contains("pairing the server failed"), "{error}");
    let manual = status["manual_command"]
        .as_str()
        .expect("a manual fallback");
    assert!(manual.contains("ssh -t -p"), "{manual}");
    assert!(manual.contains(&archive_name()), "{manual}");
    assert!(manual.contains("Add another computer"), "{manual}");
    assert!(manual.contains("computer pair --space"), "{manual}");
    assert!(
        manual.contains("--connect --install-service"),
        "the fallback prompts for a fresh token: {manual}"
    );
    assert!(
        !manual.contains("--connect-stdin"),
        "the fallback must not name the stdin form: {manual}"
    );

    // The release was installed before pairing failed, no Computer was paired,
    // and the original SSH Computer is kept.
    assert!(server.root().join(".local/bin/neha").is_file());
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert!(listed_ids(&listed).contains(&computer));
    assert!(
        !listed
            .as_array()
            .unwrap()
            .iter()
            .any(|view| view["kind"] == json!("local")),
        "no Local Computer was paired: {listed}"
    );

    socket.close(None).await.unwrap();
    release_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_pairing_that_landed_before_a_service_failure_reports_the_new_computer() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let server = mock_server().await;
    let computer = add_ssh_computer(&mut socket, &server, "Build Box", false).await;
    let credential = fake_credential();
    let script = pair_script(&credential, true);
    let (base, release_task) = serve_release(&script, false).await;

    let response = post_upgrade(
        &running,
        &token,
        computer,
        json!({"confirm": true, "release_base": base}),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
    let started: Value = response.json().await.unwrap();
    let job: Id = serde_json::from_value(started["job"].clone()).unwrap();
    let local = wait_for_recorded_computer(&server).await;
    let status = wait_for_job(&running, &token, computer, job).await;

    assert_eq!(status["state"], "failed", "{status}");
    assert_eq!(status["step"], "pair", "{status}");
    assert_eq!(
        status["completed"],
        json!(["probe", "download", "install"]),
        "{status}"
    );
    assert_eq!(
        status["computer"],
        json!(local),
        "the new Computer is reported even when the service step failed: {status}"
    );
    let error = status["error"].as_str().expect("an error");
    assert!(error.contains("was paired"), "{error}");
    assert!(error.contains(&local.to_string()), "{error}");
    let manual = status["manual_command"]
        .as_str()
        .expect("a manual fallback");
    assert!(manual.contains("was created"), "{manual}");
    assert!(
        manual.contains("loginctl enable-linger 'tester'"),
        "{manual}"
    );
    assert!(manual.contains("computer service install"), "{manual}");
    assert!(manual.contains("computer run"), "{manual}");

    // The original SSH Computer is kept, and the new Local Computer exists
    // offline for the owner to bring online.
    let listed = command(&mut socket, Id::new(), CommandCall::ComputerList).await;
    assert!(listed_ids(&listed).contains(&computer));
    let local_view = listed
        .as_array()
        .unwrap()
        .iter()
        .find(|view| view["id"] == json!(local))
        .unwrap_or_else(|| panic!("the paired Computer is listed: {listed}"));
    assert_eq!(local_view["kind"], json!("local"));
    assert!(
        !server
            .root()
            .join(".config/systemd/user/neha-computer.service")
            .exists(),
        "the failed service install wrote no unit"
    );

    socket.close(None).await.unwrap();
    release_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn an_upgrade_requires_confirmation_ownership_and_a_valid_release_base() {
    let clock = Arc::new(ManualClock::default());
    let (_dir, running, invite) = running_with_clock(Arc::clone(&clock)).await;
    let (mut socket, token) = admin(&running, &invite).await;
    let server = mock_server().await;
    let computer = add_ssh_computer(&mut socket, &server, "Build Box", false).await;
    let (_bob, bob_token) = add_joined_member(&running, "Bob").await;
    let (local, _machine) = paired_computer(&mut socket, &running).await;
    let script = "#!/bin/sh\necho 'pairing is unavailable' >&2\nexit 2\n".to_owned();
    let (base, release_task) = serve_release(&script, false).await;

    // An explicit confirmation is required, both absent and false.
    for body in [json!({}), json!({"confirm": false})] {
        let response = post_upgrade(&running, &token, computer, body).await;
        assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
        let answer: Value = response.json().await.unwrap();
        assert_eq!(answer["code"], json!("invalid_argument"));
        assert!(
            answer["message"]
                .as_str()
                .unwrap_or_default()
                .contains("confirm"),
            "{answer}"
        );
    }

    // The release base must be a plain http or https URL.
    for base in [
        "ftp://mirror.example.com/neha".to_owned(),
        "https://user:secret@mirror.example.com/neha".to_owned(),
        "https://mirror.example.com/neha?token=x".to_owned(),
    ] {
        let response = post_upgrade(
            &running,
            &token,
            computer,
            json!({"confirm": true, "release_base": base}),
        )
        .await;
        assert_eq!(
            response.status(),
            reqwest::StatusCode::BAD_REQUEST,
            "{base} was accepted"
        );
        let answer: Value = response.json().await.unwrap();
        assert!(
            !answer["message"]
                .as_str()
                .unwrap_or_default()
                .contains("secret"),
            "a refusal never echoes a credential: {answer}"
        );
    }

    // The upgrade is owner-only, and a non-owner cannot read a job either.
    let response = post_upgrade(&running, &bob_token, computer, json!({"confirm": true})).await;
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);
    let response = post_upgrade(
        &running,
        &token,
        computer,
        json!({"confirm": true, "release_base": base}),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
    let started: Value = response.json().await.unwrap();
    let job: Id = serde_json::from_value(started["job"].clone()).unwrap();
    let failed = wait_for_job_with_clock(&running, &token, computer, job, &clock).await;
    assert_eq!(failed["state"], "failed", "{failed}");
    let response = get_upgrade(&running, &bob_token, computer, job).await;
    assert_eq!(
        response.status(),
        reqwest::StatusCode::NOT_FOUND,
        "a non-owner cannot read the job"
    );
    let response = get_upgrade(&running, &token, local, job).await;
    assert_eq!(
        response.status(),
        reqwest::StatusCode::NOT_FOUND,
        "a job is only readable under its own Computer"
    );
    let response = get_upgrade(&running, &token, computer, Id::new()).await;
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);

    // Only an SSH Computer can be upgraded.
    let response = post_upgrade(&running, &token, local, json!({"confirm": true})).await;
    assert_eq!(response.status(), reqwest::StatusCode::BAD_REQUEST);
    let answer: Value = response.json().await.unwrap();
    assert!(
        answer["message"]
            .as_str()
            .unwrap_or_default()
            .contains("only an SSH Computer"),
        "{answer}"
    );
    // An unknown Computer is a 404.
    let response = post_upgrade(&running, &token, Id::new(), json!({"confirm": true})).await;
    assert_eq!(response.status(), reqwest::StatusCode::NOT_FOUND);

    // No bearer token at all is refused before any of the above.
    let response = http_client()
        .post(format!(
            "{}/api/computers/{computer}/ssh-upgrade",
            running.url()
        ))
        .json(&json!({"confirm": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);
    let response = http_client()
        .get(format!(
            "{}/api/computers/{computer}/ssh-upgrade/{job}",
            running.url()
        ))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), reqwest::StatusCode::UNAUTHORIZED);

    assert_eq!(
        ssh_upgrades_running_for_test(server_for_test(&running)),
        0,
        "only the one started job ran"
    );

    socket.close(None).await.unwrap();
    release_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_upgrade_of_the_same_computer_is_a_conflict() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let server = mock_server().await;
    let computer = add_ssh_computer(&mut socket, &server, "Build Box", false).await;
    let credential = fake_credential();
    let script = pair_script(&credential, false);
    let (base, release_task) = serve_release(&script, false).await;

    let response = post_upgrade(
        &running,
        &token,
        computer,
        json!({"confirm": true, "release_base": base}),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
    let started: Value = response.json().await.unwrap();
    let job: Id = serde_json::from_value(started["job"].clone()).unwrap();

    let conflict = post_upgrade(
        &running,
        &token,
        computer,
        json!({"confirm": true, "release_base": base}),
    )
    .await;
    assert_eq!(conflict.status(), reqwest::StatusCode::CONFLICT);
    let answer: Value = conflict.json().await.unwrap();
    assert_eq!(answer["code"], json!("conflict"), "{answer}");

    let local = wait_for_recorded_computer(&server).await;
    let mut device = connect_computer(&running, &credential, local).await;
    let status = wait_for_job(&running, &token, computer, job).await;
    assert_eq!(status["state"], "succeeded", "{status}");

    device.close(None).await.unwrap();
    socket.close(None).await.unwrap();
    release_task.abort();
    running.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn stopping_the_space_aborts_a_running_upgrade_job() {
    let (_dir, running, invite) = running().await;
    let (mut socket, token) = admin(&running, &invite).await;
    let server = mock_server().await;
    let computer = add_ssh_computer(&mut socket, &server, "Build Box", false).await;
    // A release whose binary hangs in the pair step, so the job stays running.
    let script = "#!/bin/sh\nsleep 30\n".to_owned();
    let (base, release_task) = serve_release(&script, false).await;

    let response = post_upgrade(
        &running,
        &token,
        computer,
        json!({"confirm": true, "release_base": base}),
    )
    .await;
    assert_eq!(response.status(), reqwest::StatusCode::ACCEPTED);
    let started: Value = response.json().await.unwrap();
    let job: Id = serde_json::from_value(started["job"].clone()).unwrap();

    // Wait until the job reached the hanging remote command.
    let deadline = tokio::time::Instant::now() + Duration::from_secs(20);
    loop {
        let status: Value = get_upgrade(&running, &token, computer, job)
            .await
            .json()
            .await
            .unwrap();
        if status["step"] == json!("pair") {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the job never reached the pair step: {status}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    }

    close(&running);
    let deadline = tokio::time::Instant::now() + Duration::from_secs(5);
    loop {
        if ssh_upgrades_running_for_test(server_for_test(&running)) == 0 {
            break;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "a closing Space aborts its running upgrade jobs"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    let status: Value = get_upgrade(&running, &token, computer, job)
        .await
        .json()
        .await
        .unwrap();
    assert_eq!(status["state"], "failed", "{status}");
    assert!(
        status["error"]
            .as_str()
            .unwrap_or_default()
            .contains("the Space stopped"),
        "{status}"
    );

    socket.close(None).await.unwrap();
    release_task.abort();
    running.shutdown().await;
}
