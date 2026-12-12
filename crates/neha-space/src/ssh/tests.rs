//! Module tests for the SSH Computer runtime.
//!
//! Each test runs an in-process SSH server on loopback, so the Space reaches a
//! real SSH and SFTP peer without a network or a system server.

use std::sync::Arc;
use std::time::Duration;

use neha::id::Id;
use neha::record::{SshAuthKind, SshComputerConfig};
use neha::surface::SshAuthInput;
use neha_computer::{Action, ActionStatus, ByteError, ComputerRuntime, LocalRuntime};
use russh::keys::{Algorithm, PrivateKey};

use crate::home::Home;
use crate::secrets::{Secrets, SshSecret};

use super::mock::test_support::MockSshServer;
use super::{
    SshPool, SshProbeInput, SshRuntime, SshStatus, SshTarget, read_only_refusal, secret_from_input,
    validate_settings,
};

/// One test's sealed credentials and connection pool.
struct Fixture {
    _home: tempfile::TempDir,
    pool: Arc<SshPool>,
    secrets: Arc<Secrets>,
}

impl Fixture {
    async fn new(allow_private: bool) -> Self {
        let home = tempfile::tempdir().unwrap();
        let opened = Home::open(home.path()).unwrap();
        let secrets = Arc::new(Secrets::for_test(&opened).await.unwrap());
        let pool = SshPool::new(Arc::clone(&secrets), allow_private);

        Self {
            _home: home,
            pool,
            secrets,
        }
    }

    /// Records a password-signed-in Computer that points at the mock server.
    async fn target(&self, server: &MockSshServer, read_only: bool, workspace: &str) -> SshTarget {
        let computer = Id::new();
        let secret = SshSecret::Password {
            password: server.password().to_owned(),
        };
        self.secrets
            .store_ssh_credential_for_test(computer, &secret)
            .await
            .unwrap();

        SshTarget {
            computer,
            config: SshComputerConfig {
                host: server.address().ip().to_string(),
                port: server.port(),
                username: "tester".to_owned(),
                host_key_fingerprint: server.fingerprint().to_owned(),
                auth_kind: SshAuthKind::Password,
                read_only,
            },
            workspace: workspace.to_owned(),
        }
    }

    fn runtime(&self, target: SshTarget) -> SshRuntime {
        SshRuntime::new(Arc::clone(&self.pool), target, Duration::from_secs(10))
    }
}

async fn password_input(server: &MockSshServer) -> SshSecret {
    SshSecret::Password {
        password: server.password().to_owned(),
    }
}

#[tokio::test]
async fn a_two_step_probe_learns_the_host_key_then_signs_in() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let first = fixture
        .pool
        .probe(
            None,
            SshProbeInput {
                host: "127.0.0.1",
                port: server.port(),
                username: "tester",
                auth: None,
                host_key_fingerprint: None,
            },
        )
        .await
        .unwrap();
    assert!(first.reachable);
    assert_eq!(
        first.host_key_fingerprint.as_deref(),
        Some(server.fingerprint())
    );
    assert_eq!(first.key_type.as_deref(), Some("ssh-ed25519"));
    assert!(
        first.methods.iter().any(|method| method == "publickey")
            && first.methods.iter().any(|method| method == "password"),
        "{:?}",
        first.methods
    );
    assert!(!first.auth_ok);
    assert!(!first.sftp_ok);
    assert_eq!(first.error, None);

    let secret = password_input(&server).await;
    let computer = Id::new();
    let second = fixture
        .pool
        .probe(
            Some(computer),
            SshProbeInput {
                host: "127.0.0.1",
                port: server.port(),
                username: "tester",
                auth: Some(&secret),
                host_key_fingerprint: Some(server.fingerprint()),
            },
        )
        .await
        .unwrap();
    assert!(second.reachable);
    assert!(second.auth_ok, "{second:?}");
    assert!(second.sftp_ok, "{second:?}");
    assert_eq!(second.error, None);
    let expected = std::fs::canonicalize(server.root()).unwrap();
    assert_eq!(
        second.default_cwd.as_deref(),
        Some(expected.to_string_lossy().as_ref())
    );
    assert_eq!(fixture.pool.status(computer), SshStatus::Ready);
}

#[tokio::test]
async fn credentials_are_only_sent_after_the_pinned_key_matches() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let secret = password_input(&server).await;
    let missing = fixture
        .pool
        .probe(
            None,
            SshProbeInput {
                host: "127.0.0.1",
                port: server.port(),
                username: "tester",
                auth: Some(&secret),
                host_key_fingerprint: None,
            },
        )
        .await
        .unwrap_err();
    assert_eq!(
        missing,
        "confirm the host key fingerprint before testing credentials"
    );
    assert_eq!(server.authentications(), 0);

    let wrong = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";
    let result = fixture
        .pool
        .probe(
            None,
            SshProbeInput {
                host: "127.0.0.1",
                port: server.port(),
                username: "tester",
                auth: Some(&secret),
                host_key_fingerprint: Some(wrong),
            },
        )
        .await
        .unwrap();
    assert!(result.reachable);
    assert!(!result.auth_ok);
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("does not match the pinned fingerprint"),
        "{:?}",
        result.error
    );
    assert_eq!(server.authentications(), 0);
}

#[tokio::test]
async fn a_refused_sign_in_is_reported_and_marks_the_computer_unreachable() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let computer = Id::new();
    let secret = SshSecret::Password {
        password: "wrong-password".to_owned(),
    };
    let result = fixture
        .pool
        .probe(
            Some(computer),
            SshProbeInput {
                host: "127.0.0.1",
                port: server.port(),
                username: "tester",
                auth: Some(&secret),
                host_key_fingerprint: Some(server.fingerprint()),
            },
        )
        .await
        .unwrap();
    assert!(result.reachable);
    assert!(!result.auth_ok);
    assert_eq!(
        result.error.as_deref(),
        Some("authentication failed for user tester")
    );
    assert_eq!(server.authentications(), 1);
    assert!(matches!(
        fixture.pool.status(computer),
        SshStatus::Unreachable(_)
    ));
}

#[tokio::test]
async fn a_private_key_signs_in() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let secret = secret_from_input(&SshAuthInput::PrivateKey {
        private_key: server.key_pem().to_owned(),
        passphrase: None,
    })
    .unwrap();
    let result = fixture
        .pool
        .probe(
            None,
            SshProbeInput {
                host: "127.0.0.1",
                port: server.port(),
                username: "tester",
                auth: Some(&secret),
                host_key_fingerprint: Some(server.fingerprint()),
            },
        )
        .await
        .unwrap();
    assert!(result.auth_ok, "{result:?}");
    assert!(result.sftp_ok, "{result:?}");
}

#[tokio::test]
async fn a_read_only_computer_refuses_running_and_writing_but_still_reads() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    std::fs::write(server.root().join("notes.txt"), "hello").unwrap();
    let target = fixture.target(&server, true, "").await;
    let runtime = fixture.runtime(target);

    let shell = runtime
        .execute(Action::Shell {
            command: "printf no".to_owned(),
        })
        .await;
    assert_eq!(shell.status, ActionStatus::Failed);
    assert!(
        shell
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("read-only")
    );
    let write = runtime
        .execute(Action::WriteFile {
            path: "blocked.txt".to_owned(),
            content: "no".to_owned(),
        })
        .await;
    assert_eq!(write.status, ActionStatus::Failed);
    let script = runtime
        .execute(Action::RunScript {
            name: "script.sh".to_owned(),
            content: "printf no".to_owned(),
            arguments: Vec::new(),
        })
        .await;
    assert_eq!(script.status, ActionStatus::Failed);
    assert!(matches!(
        runtime.write_bytes("blocked.bin", vec![1, 2]).await,
        Err(ByteError::Failed(_))
    ));
    assert!(!server.root().join("blocked.txt").exists());

    let read = runtime
        .execute(Action::ReadFile {
            path: "notes.txt".to_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(read.output.text, "hello");
    let list = runtime
        .execute(Action::ListFiles {
            path: ".".to_owned(),
        })
        .await;
    assert_eq!(list.status, ActionStatus::Succeeded);
    assert!(list.output.text.contains("file notes.txt"));
}

#[tokio::test]
async fn a_failed_connection_marks_the_computer_unreachable() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    fixture
        .secrets
        .store_ssh_credential_for_test(
            computer,
            &SshSecret::Password {
                password: "wrong-password".to_owned(),
            },
        )
        .await
        .unwrap();
    let runtime = fixture.runtime(target);
    let result = runtime
        .execute(Action::Shell {
            command: "printf no".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Failed);
    assert!(matches!(
        fixture.pool.status(computer),
        SshStatus::Unreachable(ref reason) if reason.contains("authentication failed")
    ));
}

#[tokio::test]
async fn a_shell_renders_the_same_text_as_the_in_process_runtime() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);
    let command = "printf 'out'; printf 'err' >&2; exit 3";
    let remote = runtime
        .execute(Action::Shell {
            command: command.to_owned(),
        })
        .await;
    let directory = tempfile::tempdir().unwrap();
    let local = LocalRuntime::new(directory.path()).unwrap();
    let local = local
        .execute(Action::Shell {
            command: command.to_owned(),
        })
        .await;

    assert_eq!(remote.status, ActionStatus::Failed);
    assert_eq!(remote.output.text, local.output.text);
    let shell = remote.output.shell.expect("a returned shell is structured");
    assert_eq!(shell.exit_code, Some(3));
    assert_eq!(shell.stdout, "out");
    assert!(shell.stdout_complete);
    assert!(shell.stdout_sha256.is_empty());
    assert_eq!(
        remote.error.as_deref(),
        Some("the command exited with code 3")
    );
}

#[tokio::test]
async fn a_run_uses_the_configured_directory_with_shell_quoting() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let directory = server.root().join("it's a work dir");
    std::fs::create_dir(&directory).unwrap();
    let workspace = directory.to_string_lossy().into_owned();
    let target = fixture.target(&server, false, &workspace).await;
    let runtime = fixture.runtime(target);
    let result = runtime
        .execute(Action::Shell {
            command: "pwd".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded);
    let expected = std::fs::canonicalize(&directory).unwrap();
    assert!(
        result
            .output
            .text
            .contains(expected.to_string_lossy().as_ref()),
        "{}",
        result.output.text
    );
}

#[tokio::test]
async fn a_run_directory_overrides_the_configured_workspace() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let workspace = server.root().join("workspace");
    let run_directory = server.root().join("run");
    std::fs::create_dir(&workspace).unwrap();
    std::fs::create_dir(&run_directory).unwrap();
    let target = fixture
        .target(&server, false, workspace.to_string_lossy().as_ref())
        .await;
    let runtime = fixture
        .runtime(target)
        .with_working_dir(run_directory.to_string_lossy().into_owned());
    let result = runtime
        .execute(Action::Shell {
            command: "pwd".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded);
    let expected = std::fs::canonicalize(&run_directory).unwrap();
    assert!(
        result
            .output
            .text
            .contains(expected.to_string_lossy().as_ref()),
        "{}",
        result.output.text
    );
}

#[tokio::test]
async fn a_command_that_runs_past_its_limit_times_out() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        Duration::from_millis(300),
    );
    let started = std::time::Instant::now();
    let result = runtime
        .execute(Action::Shell {
            command: "sleep 30".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::TimedOut);
    assert!(started.elapsed() < Duration::from_secs(10));
    assert!(
        result
            .output
            .text
            .starts_with("the command ran past its 0.3s time limit and was killed")
    );
}

#[tokio::test]
async fn a_connection_that_goes_away_is_unknown() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);

    let result = runtime
        .execute(Action::Shell {
            command: "!disconnect".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Unknown);
}

#[tokio::test]
async fn file_actions_round_trip_through_sftp() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);

    let written = runtime
        .execute(Action::WriteFile {
            path: "nested/dir.txt".to_owned(),
            content: "hello sftp".to_owned(),
        })
        .await;
    assert_eq!(written.status, ActionStatus::Succeeded, "{written:?}");
    assert_eq!(written.output.text, "wrote 10 bytes to nested/dir.txt");
    assert_eq!(
        std::fs::read_to_string(server.root().join("nested/dir.txt")).unwrap(),
        "hello sftp"
    );

    let read = runtime
        .execute(Action::ReadFile {
            path: "nested/dir.txt".to_owned(),
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded);
    assert_eq!(read.output.text, "hello sftp");

    let list = runtime
        .execute(Action::ListFiles {
            path: "nested".to_owned(),
        })
        .await;
    assert_eq!(list.status, ActionStatus::Succeeded);
    assert!(list.output.text.contains("file dir.txt"));
    let root_listing = runtime
        .execute(Action::ListFiles {
            path: ".".to_owned(),
        })
        .await;
    assert!(root_listing.output.text.contains("dir  nested"));

    runtime
        .write_bytes("other.bin", b"bytes".to_vec())
        .await
        .unwrap();
    assert_eq!(runtime.read_bytes("other.bin").await.unwrap(), b"bytes");
}

#[tokio::test]
async fn evict_forgets_the_connection_and_returns_to_ready() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let runtime = fixture.runtime(target);
    let first = runtime
        .execute(Action::Shell {
            command: "printf one".to_owned(),
        })
        .await;
    assert_eq!(first.status, ActionStatus::Succeeded);
    assert_eq!(fixture.pool.status(computer), SshStatus::Connected);

    fixture.pool.evict(computer);
    assert_eq!(fixture.pool.status(computer), SshStatus::Ready);

    let second = runtime
        .execute(Action::Shell {
            command: "printf two".to_owned(),
        })
        .await;
    assert_eq!(second.status, ActionStatus::Succeeded);
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn concurrent_first_actions_dial_once() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let runtime = Arc::new(fixture.runtime(target));
    let mut tasks = Vec::new();
    for _ in 0..4 {
        let runtime = Arc::clone(&runtime);
        tasks.push(tokio::spawn(async move {
            runtime
                .execute(Action::Shell {
                    command: "printf ok".to_owned(),
                })
                .await
        }));
    }
    for task in tasks {
        assert_eq!(task.await.unwrap().status, ActionStatus::Succeeded);
    }
    assert_eq!(server.connections(), 1);
}

#[tokio::test]
async fn a_script_reads_its_bytes_from_stdin_and_gets_quoted_arguments() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);
    let result = runtime
        .execute(Action::RunScript {
            name: "greet.sh".to_owned(),
            content: "printf '%s|%s' \"$1\" \"$2\"".to_owned(),
            arguments: vec!["it's".to_owned(), "two words".to_owned()],
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(
        result.output.text.contains("it's|two words"),
        "{}",
        result.output.text
    );
}

#[tokio::test]
async fn a_large_file_keeps_its_head_and_tail() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);
    let length = (neha_computer::MAX_READ_BYTES + 4096) as u64;
    let file = std::fs::File::create(server.root().join("large.bin")).unwrap();
    file.set_len(length).unwrap();

    let result = runtime
        .execute(Action::ReadFile {
            path: "large.bin".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(result.output.truncated);
    let omitted = length - neha_computer::HEAD_BYTES as u64 - neha_computer::TAIL_BYTES as u64;
    assert_eq!(result.output.omitted_bytes, omitted);
}

#[tokio::test]
async fn an_idle_connection_is_closed_and_redialed() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let runtime = fixture.runtime(target);
    runtime
        .execute(Action::Shell {
            command: "printf one".to_owned(),
        })
        .await;
    assert_eq!(fixture.pool.status(computer), SshStatus::Connected);

    fixture
        .pool
        .reap_idle(std::time::Instant::now() + Duration::from_secs(301));
    assert_eq!(fixture.pool.status(computer), SshStatus::Ready);

    let result = runtime
        .execute(Action::Shell {
            command: "printf two".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded);
    assert_eq!(server.connections(), 2);
}

#[test]
fn settings_and_credentials_are_checked_without_echoing_them() {
    let key = PrivateKey::random(&mut rand::rng(), Algorithm::Ed25519).unwrap();
    let fingerprint = key
        .public_key()
        .fingerprint(russh::keys::HashAlg::Sha256)
        .to_string();
    assert!(validate_settings("127.0.0.1", 22, "tester", &fingerprint).is_ok());
    for (host, port, username) in [
        ("", 22, "tester"),
        ("bad host", 22, "tester"),
        ("127.0.0.1", 0, "tester"),
        ("127.0.0.1", 22, ""),
        ("127.0.0.1", 22, "bad user"),
    ] {
        assert!(
            validate_settings(host, port, username, &fingerprint).is_err(),
            "{host:?} {port} {username:?}"
        );
    }
    assert!(validate_settings("127.0.0.1", 22, "tester", "SHA256:short").is_err());

    let pem = key
        .to_openssh(russh::keys::ssh_key::LineEnding::LF)
        .unwrap()
        .to_string();
    assert!(
        secret_from_input(&SshAuthInput::PrivateKey {
            private_key: pem,
            passphrase: None,
        })
        .is_ok()
    );
    let error = secret_from_input(&SshAuthInput::PrivateKey {
        private_key: "not a private key".to_owned(),
        passphrase: None,
    })
    .unwrap_err();
    assert_eq!(error, "the private key cannot be read");
    assert!(!error.contains("not a private key"));
    assert!(
        secret_from_input(&SshAuthInput::Password {
            password: String::new(),
        })
        .is_err()
    );
    assert!(
        secret_from_input(&SshAuthInput::Password {
            password: "x".repeat(1025),
        })
        .is_err()
    );
}

#[test]
fn only_running_or_writing_tools_are_refused_on_a_read_only_computer() {
    for tool in ["shell", "write_file", "run_skill_script"] {
        let refusal = read_only_refusal(tool).expect(tool);
        assert!(refusal.contains("read-only"), "{refusal}");
    }
    for tool in ["read_file", "list_files", "transfer_file"] {
        assert_eq!(read_only_refusal(tool), None, "{tool}");
    }
}
