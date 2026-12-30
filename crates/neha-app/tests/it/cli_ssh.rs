//! End-to-end CLI tests for SSH Computers.
//!
//! Each test drives the real `neha` binary against a real Space and an SSH
//! server that runs in this test process on loopback. The Space's Local
//! deployment reaches private endpoints, so the two processes meet without a
//! network.

use std::path::PathBuf;
use std::process::Output;
use std::sync::Arc;

use axum::Router;
use axum::routing::get;
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::{SinkExt as _, StreamExt as _};
use neha_space::test_support::ssh::{ExecAnswer, ExecHook, MockHooks, MockSshServer};
use sha2::{Digest as _, Sha256};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;

use crate::cli::{self, SpaceProcess};

/// A fingerprint no mock server presents; its shape is valid.
const WRONG_FINGERPRINT: &str = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

/// One Local Space, its signed-in owner, and one in-process SSH host.
struct Fixture {
    /// The Space process; dropping it stops the Space.
    _space: Option<SpaceProcess>,
    /// The mock SSH server; dropping it stops the server.
    server: MockSshServer,
    /// The runtime the mock SSH server runs on; it outlives the server.
    _runtime: tokio::runtime::Runtime,
    /// The Space's first URL; a restart keeps its port.
    url: String,
    /// The temporary directory that holds the home, credential, and key.
    directory: tempfile::TempDir,
    /// The CLI's home inside the temporary directory.
    home: PathBuf,
    /// The CLI's saved credential inside the temporary directory.
    credential: PathBuf,
}

impl Fixture {
    /// Starts one Space, one mock SSH host, and its owner.
    fn open() -> Self {
        let directory = tempfile::tempdir().expect("a test directory");
        let home = directory.path().join("home");
        let credential = directory.path().join("session").join("credential.json");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_all()
            .build()
            .expect("a runtime for the mock SSH server");
        // The upgrade checks that the account's user service survives logout;
        // the test host answers as an account with lingering enabled.
        let hook: ExecHook = Arc::new(|command| {
            command
                .contains("loginctl")
                .then(|| ExecAnswer::ok("Linger=yes\n"))
        });
        let server = runtime.block_on(MockSshServer::start_with(MockHooks {
            exec_hook: Some(hook),
            ..MockHooks::default()
        }));
        let (space, url, invite) = cli::serve(&home);
        let invite = invite.expect("a fresh Space prints an invitation");
        cli::run(&home, &credential, &["join", &invite, "--name", "Ada"]);
        Self {
            _space: Some(space),
            url,
            server,
            _runtime: runtime,
            directory,
            home,
            credential,
        }
    }

    /// The mock server's `user@host:port` target.
    fn target(&self) -> String {
        format!("tester@127.0.0.1:{}", self.server.port())
    }

    /// Writes the mock server's client key and returns the file path.
    fn key_file(&self) -> PathBuf {
        let path = self.directory.path().join("id_ed25519");
        std::fs::write(&path, self.server.key_pem()).expect("the client key");
        path
    }

    /// Runs one command and returns its standard output.
    fn run(&self, arguments: &[&str]) -> String {
        cli::run(&self.home, &self.credential, arguments)
    }

    /// Runs one command and returns its whole answer.
    fn cli(&self, arguments: &[&str]) -> Output {
        cli::cli(&self.home, &self.credential, arguments)
    }

    /// Runs one command with extra environment variables.
    fn cli_with_env(&self, arguments: &[&str], environment: &[(&str, &str)]) -> Output {
        cli::cli_with_env(&self.home, &self.credential, arguments, environment)
    }

    /// Adds one key-signed SSH Computer and returns its id.
    fn add(&self, name: &str) -> String {
        let key_file = self.key_file();
        let output = self.run(&[
            "computer",
            "ssh",
            "add",
            &self.target(),
            "--name",
            name,
            "--key-file",
            key_file.to_str().expect("the key path"),
            "--fingerprint",
            self.server.fingerprint(),
        ]);
        assert!(output.contains("Authentication: ok"), "{output}");
        added_id(&output)
    }

    /// Returns the `computer list` row of one Computer.
    fn row(&self, id: &str) -> String {
        let listing = self.run(&["computer", "list"]);
        listing
            .lines()
            .find(|line| line.starts_with(&format!("{id}  ")))
            .unwrap_or_else(|| panic!("`{listing}` has no row for {id}"))
            .to_owned()
    }
}

/// Returns the id in an `Added SSH Computer <id> (<name>) at ...` line.
fn added_id(output: &str) -> String {
    let added = output
        .lines()
        .find_map(|line| line.strip_prefix("Added SSH Computer "))
        .unwrap_or_else(|| panic!("`{output}` does not name the added Computer"));
    added
        .split_whitespace()
        .next()
        .expect("the added id")
        .to_owned()
}

#[test]
fn a_probe_reports_the_host_key_before_it_sends_a_credential() {
    let fixture = Fixture::open();
    let authentications = fixture.server.authentications();
    let output = fixture.run(&["computer", "ssh", "probe", &fixture.target()]);
    assert!(output.contains(fixture.server.fingerprint()), "{output}");
    assert!(output.contains("ssh-ed25519"), "{output}");
    assert!(output.contains("publickey"), "{output}");
    assert!(output.contains("password"), "{output}");
    // The advice names how to pin the key for the credential test.
    assert!(output.contains("--fingerprint"), "{output}");
    assert_eq!(
        fixture.server.authentications(),
        authentications,
        "the first step sends no credential"
    );
}

#[test]
fn a_key_file_from_the_environment_tests_the_sign_in() {
    let fixture = Fixture::open();
    let key_file = fixture.key_file();
    let output = fixture.cli_with_env(
        &[
            "computer",
            "ssh",
            "probe",
            &fixture.target(),
            "--fingerprint",
            fixture.server.fingerprint(),
        ],
        &[(
            "NEHA_SSH_KEY_FILE",
            key_file.to_str().expect("the key path"),
        )],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Authentication: ok"), "{stdout}");
    assert!(stdout.contains("SFTP: yes"), "{stdout}");
}

#[test]
fn an_explicit_password_file_wins_over_the_environment_key_file() {
    let fixture = Fixture::open();
    let key_file = fixture.key_file();
    let password_file = fixture.directory.path().join("password");
    std::fs::write(&password_file, fixture.server.password()).expect("the password file");
    let output = fixture.cli_with_env(
        &[
            "computer",
            "ssh",
            "probe",
            &fixture.target(),
            "--password-file",
            password_file.to_str().expect("the password path"),
            "--fingerprint",
            fixture.server.fingerprint(),
        ],
        &[(
            "NEHA_SSH_KEY_FILE",
            key_file.to_str().expect("the key path"),
        )],
    );
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("Authentication: ok"), "{stdout}");
    assert!(
        fixture.server.authentications() >= 1,
        "the named password file signed in, not the environment key file"
    );
}

#[test]
fn an_added_ssh_computer_signs_in_with_its_key_and_lists_ready() {
    let fixture = Fixture::open();
    let id = fixture.add("Build Box");
    let row = fixture.row(&id);
    assert!(row.contains("  ssh  "), "{row}");
    assert!(row.contains(&fixture.target()), "{row}");
    assert!(row.contains("  Ready  "), "{row}");
    assert!(!row.contains("[read-only]"), "{row}");
}

#[test]
fn an_ssh_computer_survives_a_space_restart() {
    let mut fixture = Fixture::open();
    let id = fixture.add("Build Box");
    // Restart the Space on a freshly bound ephemeral port and repoint the
    // saved credential so parallel tests never race to rebind the old port.
    drop(fixture._space.take());
    let (space, restarted_url, _) = cli::serve(&fixture.home);
    fixture.url = restarted_url.clone();
    cli::repoint_credential_origin(
        &fixture.credential,
        &cli::canonical_local_origin(&fixture.home, &restarted_url),
    );
    fixture._space = Some(space);
    let probe = fixture.run(&["computer", "ssh", "probe", "--computer", &id]);
    assert!(probe.contains("Authentication: ok"), "{probe}");
    assert!(
        fixture.row(&id).contains("  Ready  "),
        "{}",
        fixture.row(&id)
    );
}

#[test]
fn a_password_file_signs_an_added_computer_in() {
    let fixture = Fixture::open();
    let password_file = fixture.directory.path().join("password");
    std::fs::write(&password_file, fixture.server.password()).expect("the password file");
    let output = fixture.run(&[
        "computer",
        "ssh",
        "add",
        &fixture.target(),
        "--name",
        "Build Box",
        "--password-file",
        password_file.to_str().expect("the password path"),
        "--fingerprint",
        fixture.server.fingerprint(),
    ]);
    assert!(output.contains("Authentication: ok"), "{output}");
    assert!(
        fixture.server.authentications() >= 1,
        "the password signed in"
    );
    let row = fixture.row(&added_id(&output));
    assert!(row.contains("  Ready  "), "{row}");
}

#[test]
fn a_non_interactive_add_asks_for_the_fingerprint_and_adds_nothing() {
    let fixture = Fixture::open();
    let key_file = fixture.key_file();
    let output = fixture.cli(&[
        "computer",
        "ssh",
        "add",
        &fixture.target(),
        "--name",
        "Build Box",
        "--key-file",
        key_file.to_str().expect("the key path"),
    ]);
    assert!(!output.status.success(), "an unconfirmed add must fail");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains(fixture.server.fingerprint()), "{stdout}");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("stdin is not a terminal"), "{stderr}");
    assert!(stderr.contains(fixture.server.fingerprint()), "{stderr}");
    assert!(stderr.contains("--fingerprint"), "{stderr}");
    // Only the host-key step connected; the credential step never ran.
    assert_eq!(
        fixture.server.connections(),
        1,
        "no credential was sent before the host key was confirmed"
    );
    let listing = fixture.run(&["computer", "list"]);
    assert!(!listing.contains("Build Box"), "{listing}");
}

#[test]
fn a_wrong_fingerprint_signs_in_nowhere_and_adds_nothing() {
    let fixture = Fixture::open();
    let key_file = fixture.key_file();
    let output = fixture.cli(&[
        "computer",
        "ssh",
        "add",
        &fixture.target(),
        "--name",
        "Build Box",
        "--key-file",
        key_file.to_str().expect("the key path"),
        "--fingerprint",
        WRONG_FINGERPRINT,
    ]);
    assert!(!output.status.success(), "the add must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains(WRONG_FINGERPRINT), "{stderr}");
    assert!(stderr.contains(fixture.server.fingerprint()), "{stderr}");
    let listing = fixture.run(&["computer", "list"]);
    assert!(!listing.contains("Build Box"), "{listing}");
}

#[test]
fn a_relative_default_directory_is_refused_with_the_space_reason() {
    let fixture = Fixture::open();
    let key_file = fixture.key_file();
    let output = fixture.cli(&[
        "computer",
        "ssh",
        "add",
        &fixture.target(),
        "--name",
        "Build Box",
        "--key-file",
        key_file.to_str().expect("the key path"),
        "--fingerprint",
        fixture.server.fingerprint(),
        "--working-dir",
        "./app",
    ]);
    assert!(
        !output.status.success(),
        "a relative default directory must fail"
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("the default remote directory must be an absolute path"),
        "{stderr}"
    );
    let listing = fixture.run(&["computer", "list"]);
    assert!(!listing.contains("Build Box"), "{listing}");
}

#[test]
fn an_update_marks_the_computer_read_only_and_a_re_test_uses_the_stored_key() {
    let fixture = Fixture::open();
    let id = fixture.add("Build Box");
    let output = fixture.run(&["computer", "ssh", "update", &id, "--read-only", "on"]);
    assert!(
        output.contains(&format!("Updated SSH Computer {id}")),
        "{output}"
    );
    let row = fixture.row(&id);
    assert!(row.contains("[read-only]"), "{row}");
    assert!(row.contains("  Ready  "), "{row}");

    let probe = fixture.run(&["computer", "ssh", "probe", "--computer", &id]);
    assert!(
        probe.contains("Authentication: ok (stored credential)"),
        "{probe}"
    );
    assert!(probe.contains("SFTP: yes"), "{probe}");
}

#[test]
fn a_deleted_ssh_computer_leaves_the_list() {
    let fixture = Fixture::open();
    let id = fixture.add("Build Box");
    let output = fixture.run(&["computer", "delete", &id]);
    assert_eq!(output.trim(), format!("Deleted Computer {id}."), "{output}");
    let listing = fixture.run(&["computer", "list"]);
    assert!(
        !listing
            .lines()
            .any(|line| line.starts_with(&format!("{id}  "))),
        "{listing}"
    );
}

/// The credential the fake release script generates for the new Local
/// Computer; a valid 32-byte URL-safe base64 secret.
fn fake_credential() -> String {
    URL_SAFE_NO_PAD.encode([0x5b_u8; 32])
}

/// The architecture `uname -m` reports on this test machine.
fn host_arch() -> &'static str {
    match std::env::consts::ARCH {
        "aarch64" => "aarch64",
        _ => "x86_64",
    }
}

/// Returns the lowercase hex SHA-256 of some bytes.
fn sha256_hex(bytes: &[u8]) -> String {
    Sha256::digest(bytes)
        .iter()
        .map(|byte| format!("{byte:02x}"))
        .collect()
}

/// The fake `neha` binary the release archive installs.
///
/// It reads the one-time token from stdin, refuses to find it in its own
/// arguments or environment, redeems it at the Space for a Local Computer,
/// records the answer under the mock home, and writes a fake user service.
fn pair_script(credential: &str) -> String {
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
printf '%s' "$response" > "$HOME/.fake-neha-pair"
mkdir -p "$HOME/.config/systemd/user"
printf 'installed\n' > "$HOME/.config/systemd/user/neha-computer.service"
echo 'paired'
"#,
        credential = credential,
    )
}

/// Packs one fake release archive on disk with the system `tar` and serves it
/// with its `.sha256` file over loopback HTTP.
fn serve_release(
    runtime: &tokio::runtime::Runtime,
    directory: &std::path::Path,
    script: &str,
    tamper_checksum: bool,
) -> (String, tokio::task::JoinHandle<()>) {
    let stage = directory.join("release-stage");
    std::fs::create_dir_all(&stage).expect("the release stage");
    let script_path = stage.join("neha");
    std::fs::write(&script_path, script).expect("the fake neha script");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755))
            .expect("the fake neha is executable");
    }
    let name = format!(
        "neha-v{}-linux-{}.tar.gz",
        env!("CARGO_PKG_VERSION"),
        host_arch()
    );
    let archive_path = stage.join(&name);
    let status = std::process::Command::new("tar")
        .arg("-czf")
        .arg(&archive_path)
        .arg("-C")
        .arg(&stage)
        .arg("neha")
        .status()
        .expect("tar runs");
    assert!(status.success(), "tar packed the fake release");
    let archive = std::fs::read(&archive_path).expect("the archive bytes");
    let digest = if tamper_checksum {
        sha256_hex(b"a different archive")
    } else {
        sha256_hex(&archive)
    };
    let checksum_text = format!("{digest}  {name}\n");
    let archive_route = format!("/{name}");
    let checksum_route = format!("/{name}.sha256");
    let listener = runtime.block_on(async {
        tokio::net::TcpListener::bind(("127.0.0.1", 0))
            .await
            .expect("a release listener")
    });
    let address = listener.local_addr().expect("a bound release address");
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
    let task = runtime.spawn(async move {
        let _ = axum::serve(listener, router).await;
    });

    (format!("http://{address}"), task)
}

/// Connects a fake Local Computer daemon for one paired Computer and holds the
/// channel open until the test runtime stops.
fn connect_daemon(
    runtime: &tokio::runtime::Runtime,
    origin: &str,
    credential: String,
    computer: String,
) -> tokio::task::JoinHandle<()> {
    let ws_url = format!(
        "{}/api/computer/socket",
        origin.replacen("http://", "ws://", 1)
    );
    runtime.spawn(async move {
        let mut request = ws_url
            .into_client_request()
            .expect("a Computer socket request");
        request.headers_mut().insert(
            "authorization",
            format!("Bearer {credential}")
                .parse()
                .expect("a Computer Bearer header"),
        );
        let (mut socket, _) = neha_computer_daemon::daemon::connect_websocket(request, None, true)
            .await
            .expect("the fake daemon connects");
        let hello = serde_json::json!({
            "type": "hello",
            "version": neha_computer::channel::CHANNEL_VERSION,
            "computer": computer,
            "workspace": "/tmp/neha-upgrade-workspace",
            "sandbox": true,
        });
        socket
            .send(Message::Text(
                serde_json::to_string(&hello).expect("a hello frame").into(),
            ))
            .await
            .expect("the fake daemon greets");
        while let Some(message) = socket.next().await {
            if message.is_err() {
                break;
            }
        }
    })
}

/// Waits until the fake pair script recorded the new Local Computer.
fn wait_for_recorded_computer(server: &MockSshServer) -> String {
    let path = server.root().join(".fake-neha-pair");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
    loop {
        if let Ok(text) = std::fs::read_to_string(&path)
            && let Ok(body) = serde_json::from_str::<serde_json::Value>(&text)
            && let Some(id) = body["computer"].as_str()
        {
            return id.to_owned();
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the fake pair script never recorded a Computer"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

#[test]
fn an_upgrade_from_the_cli_installs_pairs_and_reports_the_local_computer() {
    let fixture = Fixture::open();
    let id = fixture.add("Build Box");
    let credential = fake_credential();
    let script = pair_script(&credential);
    let (base, release_task) =
        serve_release(&fixture._runtime, fixture.directory.path(), &script, false);

    // The Local deployment's canonical origin is the one the Space's public
    // URL names; its loopback listener redirects to it.
    let port = fixture
        .url
        .rsplit(':')
        .next()
        .expect("the Space URL names its port");
    let origin = format!(
        "http://{}:{port}",
        neha_deployment::local_domain(&fixture.home)
    );
    let home = fixture.home.clone();
    let credential_file = fixture.credential.clone();
    let arguments = [
        "computer".to_owned(),
        "ssh".to_owned(),
        "upgrade".to_owned(),
        id.clone(),
        "--yes".to_owned(),
        "--release-base".to_owned(),
        base,
    ];
    let cli_thread = std::thread::spawn(move || {
        let arguments: Vec<&str> = arguments.iter().map(String::as_str).collect();
        cli::cli(&home, &credential_file, &arguments)
    });

    // The release's fake `neha` pairs the server and records the Computer it
    // was given; connect a fake daemon so the job's wait step sees it online.
    let local = wait_for_recorded_computer(&fixture.server);
    let daemon = connect_daemon(&fixture._runtime, &origin, credential, local.clone());
    let output = cli_thread.join().expect("the CLI thread finishes");
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&output.stderr).into_owned();
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {stderr}"
    );
    assert!(stdout.contains("Step: probe"), "{stdout}");
    assert!(stdout.contains("Step: download"), "{stdout}");
    assert!(stdout.contains("Step: wait"), "{stdout}");
    assert!(
        stdout.contains(&format!("Upgraded to Local Computer {local}")),
        "{stdout}"
    );
    assert!(
        stdout.contains(&format!("The SSH Computer {id} is kept")),
        "{stdout}"
    );

    // Both Computers are listed: the original SSH Computer is kept.
    let listing = fixture.run(&["computer", "list"]);
    assert!(
        listing
            .lines()
            .any(|line| line.starts_with(&format!("{id}  "))),
        "{listing}"
    );
    assert!(
        listing
            .lines()
            .any(|line| line.starts_with(&format!("{local}  "))),
        "{listing}"
    );
    // The verified release's binary was installed under the mock home.
    assert_eq!(
        std::fs::read_to_string(fixture.server.root().join(".local/bin/neha")).unwrap(),
        script
    );

    daemon.abort();
    release_task.abort();
}

#[test]
fn a_failed_upgrade_reports_the_step_the_error_and_the_manual_fallback() {
    let fixture = Fixture::open();
    let id = fixture.add("Build Box");
    let credential = fake_credential();
    let script = pair_script(&credential);
    let (base, release_task) =
        serve_release(&fixture._runtime, fixture.directory.path(), &script, true);

    let output = fixture.cli(&[
        "computer",
        "ssh",
        "upgrade",
        &id,
        "--yes",
        "--release-base",
        &base,
    ]);
    assert!(!output.status.success(), "a failed upgrade exits non-zero");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stdout.contains("Step: probe"), "{stdout}\n{stderr}");
    assert!(stdout.contains("Step: download"), "{stdout}\n{stderr}");
    assert!(
        stderr.contains("The upgrade failed at step download"),
        "{stderr}"
    );
    assert!(
        stderr.contains("checksum") || stderr.contains("SHA-256"),
        "{stderr}"
    );
    assert!(stderr.contains("Add another computer"), "{stderr}");
    assert!(stderr.contains("computer pair --space"), "{stderr}");
    assert!(
        !stderr.contains("--connect-stdin"),
        "the fallback prompts for a fresh token: {stderr}"
    );

    // Nothing was installed, no service was written, and the SSH Computer is
    // still listed.
    assert!(!fixture.server.root().join(".local/bin/neha").exists());
    assert!(!fixture.server.root().join(".fake-neha-pair").exists());
    let listing = fixture.run(&["computer", "list"]);
    assert!(
        listing
            .lines()
            .any(|line| line.starts_with(&format!("{id}  "))),
        "{listing}"
    );

    release_task.abort();
}

#[test]
fn an_upgrade_without_yes_from_a_non_terminal_is_refused() {
    let fixture = Fixture::open();
    let id = fixture.add("Build Box");
    let output = fixture.cli(&["computer", "ssh", "upgrade", &id]);
    assert!(!output.status.success(), "an unconfirmed upgrade must fail");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("stdin is not a terminal"), "{stderr}");
    assert!(stderr.contains("--yes"), "{stderr}");
    assert!(!fixture.server.root().join(".local/bin/neha").exists());
    let listing = fixture.run(&["computer", "list"]);
    assert!(
        listing
            .lines()
            .any(|line| line.starts_with(&format!("{id}  "))),
        "{listing}"
    );
}

#[test]
fn an_upgrade_with_a_credentialed_release_base_is_refused_locally() {
    let fixture = Fixture::open();
    let id = fixture.add("Build Box");
    let connections = fixture.server.connections();
    let output = fixture.cli(&[
        "computer",
        "ssh",
        "upgrade",
        &id,
        "--yes",
        "--release-base",
        "https://user:secret@mirror.example.com/neha",
    ]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("--release-base"), "{stderr}");
    assert!(!stderr.contains("secret"), "{stderr}");
    assert_eq!(
        fixture.server.connections(),
        connections,
        "the local refusal never dials the SSH host again"
    );
}

/// Returns whether this machine can give a command a pseudo-terminal.
fn tty_available() -> bool {
    std::process::Command::new("script")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

/// Quotes one argument for a POSIX shell.
fn shell_quote(value: &str) -> String {
    format!("'{}'", value.replace('\'', "'\\''"))
}

#[test]
fn an_upgrade_on_a_terminal_prints_its_plan_and_stops_when_declined() {
    if !tty_available() {
        return;
    }
    let fixture = Fixture::open();
    let id = fixture.add("Build Box");
    let connections = fixture.server.connections();
    let line = [
        env!("CARGO_BIN_EXE_neha"),
        "computer",
        "ssh",
        "upgrade",
        id.as_str(),
    ]
    .iter()
    .map(|argument| shell_quote(argument))
    .collect::<Vec<_>>()
    .join(" ");
    let mut child = std::process::Command::new("script")
        .args(["-qec", &line, "/dev/null"])
        .env("NEHA_HOME", &fixture.home)
        .env("NEHA_CREDENTIAL", &fixture.credential)
        .env("NEHA_PROVIDER_KEY", "sk-test")
        .env("NEHA_PASSWORD", "correct horse battery")
        .env_remove("NEHA_SSH_KEY_FILE")
        .env_remove("NEHA_SSH_PASSPHRASE")
        .env_remove("NEHA_SSH_PASSWORD")
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("script runs the CLI on a terminal");
    {
        use std::io::Write as _;
        child
            .stdin
            .as_mut()
            .expect("a terminal stdin")
            .write_all(b"n\n")
            .expect("decline the upgrade");
    }
    let output = child.wait_with_output().expect("the CLI exits");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    let combined = format!("{stdout}\n{stderr}");
    assert!(
        !output.status.success(),
        "a declined upgrade exits non-zero: {combined}"
    );
    assert!(
        combined.contains("Upgrade SSH Computer Build Box"),
        "{combined}"
    );
    assert!(combined.contains("The Space will:"), "{combined}");
    assert!(combined.contains("[y/N]"), "{combined}");
    assert!(combined.contains("cancelled"), "{combined}");
    assert_eq!(
        fixture.server.connections(),
        connections,
        "a declined upgrade dials nothing"
    );
    assert!(!fixture.server.root().join(".local/bin/neha").exists());
}
