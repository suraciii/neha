//! End-to-end CLI tests for SSH Computers.
//!
//! Each test drives the real `neha` binary against a real Space and an SSH
//! server that runs in this test process on loopback. The Space's Local
//! deployment reaches private endpoints, so the two processes meet without a
//! network.

use std::path::PathBuf;
use std::process::Output;

use neha_space::test_support::ssh::MockSshServer;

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
        let server = runtime.block_on(MockSshServer::start());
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
    let port: u16 = fixture
        .url
        .rsplit(':')
        .next()
        .and_then(|port| port.parse().ok())
        .expect("the Space URL names its port");
    // Restart the Space on the same origin so the CLI's saved credential still
    // reaches it; the SSH Computer and its sealed key must survive.
    drop(fixture._space.take());
    std::thread::sleep(std::time::Duration::from_millis(300));
    fixture._space = Some(cli::serve_on(&fixture.home, port).0);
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
        "--workspace",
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
