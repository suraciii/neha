//! Module tests for the SSH Computer runtime.
//!
//! Each test runs an in-process SSH server on loopback, so the Space reaches a
//! real SSH and SFTP peer without a network or a system server.

use std::collections::HashMap;
use std::future::Future as _;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll, Waker};
use std::time::Duration;

use neha::computer::{
    Action, ActionStatus, ByteError, ComputerRuntime, HEAD_BYTES, Picture, PictureFormat,
    TAIL_BYTES,
};
use neha::id::Id;
use neha::record::{SshAuthKind, SshComputerConfig};
use neha::surface::SshAuthInput;
use russh::keys::{Algorithm, PrivateKey};

use crate::{SshCredentialStore, SshSecret};

use super::exec::{kill_channel_for_test, test_cleanup::CleanupStall};
use super::mock::test_support::{
    ChannelRefusal, ExecAnswer, ExecHook, MockHooks, MockSshServer, StallGate,
};
use super::pool::{CHANGED_AFTER_START, CHANGED_WHILE_REACHING, MAX_CHANNELS, MAX_CONNECTION_AGE};
use super::runtime::{MAX_LIST_ENTRIES, MAX_SFTP_WRITE};
use super::{
    SshEgress, SshPool, SshProbeInput, SshRuntime, SshStatus, SshTarget, read_only_refusal,
    secret_from_input, validate_settings,
};

/// One test's in-memory credential store. It stands in for the Space's sealed
/// store so the pool's credential seam is exercised without a database.
#[derive(Default)]
struct TestCredentialStore {
    credentials: Mutex<HashMap<Id, SshSecret>>,
}

impl TestCredentialStore {
    /// Stores the credential one Computer signs in with.
    async fn store_ssh_credential_for_test(
        &self,
        computer: Id,
        secret: &SshSecret,
    ) -> Result<(), String> {
        self.credentials
            .lock()
            .unwrap_or_else(|error| error.into_inner())
            .insert(computer, secret.clone());
        Ok(())
    }
}

impl SshCredentialStore for TestCredentialStore {
    fn ssh_credential<'a>(
        &'a self,
        computer: Id,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<Option<SshSecret>, String>> + Send + 'a>>
    {
        Box::pin(async move {
            Ok(self
                .credentials
                .lock()
                .unwrap_or_else(|error| error.into_inner())
                .get(&computer)
                .cloned())
        })
    }
}

/// One test's credential store and connection pool.
struct Fixture {
    pool: Arc<SshPool>,
    secrets: Arc<TestCredentialStore>,
}

/// Shortened exec interrupt grace used by unit-test pools so timeout-escalation
/// cases run without burning two wall-clock seconds each.
const TEST_INTERRUPT_GRACE: Duration = Duration::from_millis(200);
/// Shortened channel cleanup timeout used by unit-test pools.
const TEST_CLEANUP_TIMEOUT: Duration = Duration::from_millis(800);

impl Fixture {
    /// The egress policy one fixture Space runs under.
    fn egress(allow_private: bool) -> SshEgress {
        SshEgress {
            allow_private,
            allowlist: std::sync::Arc::from([]),
            proxy_delegated: false,
        }
    }

    async fn new(allow_private: bool) -> Self {
        let secrets = Arc::new(TestCredentialStore::default());
        let pool = SshPool::with_all_timeouts_for_test(
            secrets.clone(),
            Fixture::egress(allow_private),
            Duration::from_secs(10),
            Duration::from_secs(10),
            TEST_INTERRUPT_GRACE,
            TEST_CLEANUP_TIMEOUT,
        );

        Self { pool, secrets }
    }

    /// Builds a pool with the given dial and probe-step limits.
    async fn with_timeouts(
        allow_private: bool,
        dial_timeout: Duration,
        setup_timeout: Duration,
    ) -> Self {
        let secrets = Arc::new(TestCredentialStore::default());
        let pool = SshPool::with_all_timeouts_for_test(
            secrets.clone(),
            Self::egress(allow_private),
            dial_timeout,
            setup_timeout,
            TEST_INTERRUPT_GRACE,
            TEST_CLEANUP_TIMEOUT,
        );

        Self { pool, secrets }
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
        let generation = self.pool.generation(target.computer);
        SshRuntime::new(
            Arc::clone(&self.pool),
            target,
            generation,
            Duration::from_secs(10),
            test_encoder,
        )
    }
}

/// The picture encoder these runtime tests inject: none reads an image file.
fn test_encoder(_bytes: &[u8], format: PictureFormat) -> Result<Picture, String> {
    Err(format!(
        "{} pictures are not configured in this test",
        format.name()
    ))
}

/// The picture encoder one test injects to prove the runtime carries one.
fn fake_picture_encoder(bytes: &[u8], format: PictureFormat) -> Result<Picture, String> {
    if format != PictureFormat::Png || !bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Err("not a PNG this test encodes".to_owned());
    }
    Ok(Picture {
        media_type: "image/jpeg",
        bytes: vec![0xff, 0xd8, 0xff, 0xd9].into(),
        width: 4,
        height: 3,
        display_width: 4,
        display_height: 3,
    })
}

/// A credential store that cannot open a credential.
struct FailingStore;

impl SshCredentialStore for FailingStore {
    fn ssh_credential<'a>(
        &'a self,
        _computer: Id,
    ) -> Pin<Box<dyn std::future::Future<Output = Result<Option<SshSecret>, String>> + Send + 'a>>
    {
        Box::pin(async { Err("the vault is sealed".to_owned()) })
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

    let edit = runtime
        .execute(Action::EditFile {
            path: "notes.txt".to_owned(),
            old_string: "hello".to_owned(),
            new_string: "no".to_owned(),
            replace_all: false,
        })
        .await;
    assert_eq!(edit.status, ActionStatus::Failed);
    assert!(
        edit.error
            .as_deref()
            .unwrap_or_default()
            .contains("read-only")
    );
    let read = runtime
        .execute(Action::ReadFile {
            path: "notes.txt".to_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded, "{read:?}");
    assert_eq!(
        read.output.text,
        "1: hello\n\n(End of file - total 1 lines)"
    );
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
async fn a_shell_renders_its_exit_and_both_streams() {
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

    assert_eq!(remote.status, ActionStatus::Failed);
    assert_eq!(
        remote.output.text,
        "exit code: 3\nstdout:\nout\nstderr:\nerr\n"
    );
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
async fn a_large_exec_output_streams_past_the_receive_window_and_truncates() {
    let total = 3 * 1024 * 1024 + 4096;
    let head = "BEGIN-LARGE-OUTPUT\n";
    let tail = "\nEND-LARGE-OUTPUT";
    let mut stdout = String::with_capacity(total);
    stdout.push_str(head);
    stdout.push_str(&"x".repeat(total - head.len() - tail.len()));
    stdout.push_str(tail);
    let hook: ExecHook = Arc::new(move |command| {
        if command.trim() == "large-output" {
            Some(ExecAnswer::ok(stdout.clone()))
        } else {
            None
        }
    });
    let server = MockSshServer::start_with(MockHooks {
        exec_hook: Some(hook),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        runtime.execute(Action::Shell {
            command: "large-output".to_owned(),
        }),
    )
    .await
    .expect("a large exec output streams past the receive window without stalling");

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(result.output.truncated, "{result:?}");
    let omitted = (total - (HEAD_BYTES + TAIL_BYTES)) as u64;
    assert_eq!(result.output.omitted_bytes, omitted, "{result:?}");
    assert!(
        result
            .output
            .text
            .starts_with("exit code: 0\nstdout:\nBEGIN-LARGE-OUTPUT\n"),
        "{}",
        result.output.text
    );
    assert!(result.output.text.contains(tail), "{}", result.output.text);
    assert!(
        result
            .output
            .text
            .contains(&format!("[... {omitted} bytes omitted ...]")),
        "{}",
        result.output.text
    );
    assert!(
        result.output.shell.is_none(),
        "stdout past the raw budget is not returned complete"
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
async fn a_failed_cd_does_not_run_the_rest_of_a_compound_command_in_home() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let missing = server.root().join("missing directory");
    let target = fixture
        .target(&server, false, missing.to_string_lossy().as_ref())
        .await;
    let runtime = fixture.runtime(target);
    let result = runtime
        .execute(Action::Shell {
            command: "pwd; printf ran-after-failed-cd".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(
        !result.output.text.contains("ran-after-failed-cd"),
        "the rest of a compound command ran after cd failed: {}",
        result.output.text
    );
}

#[tokio::test]
async fn a_multiline_command_starts_with_a_comment_in_the_base_directory() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let directory = server.root().join("multiline");
    std::fs::create_dir(&directory).unwrap();
    let target = fixture
        .target(&server, false, directory.to_string_lossy().as_ref())
        .await;
    let runtime = fixture.runtime(target);
    let result = runtime
        .execute(Action::Shell {
            command: "# a leading comment\npwd".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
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
async fn a_timed_out_command_gets_term_then_kill() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let generation = fixture.pool.generation(target.computer);
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_millis(100),
        test_encoder,
    );
    let result = runtime
        .execute(Action::Shell {
            command: "sleep 30".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::TimedOut);
    let times = wait_for_signal_times(&server, "KILL").await;
    let term = times
        .iter()
        .find(|(name, _)| name.contains("TERM"))
        .map(|(_, at)| *at)
        .expect("the timeout sent TERM");
    let kill = times
        .iter()
        .find(|(name, _)| name.contains("KILL"))
        .map(|(_, at)| *at)
        .expect("the timeout sent KILL");
    // Server-side receipt timestamps can observe slightly less than the client's
    // full grace wait when TCP/scheduler jitter delays TERM more than KILL.
    let min_gap = TEST_INTERRUPT_GRACE.saturating_sub(Duration::from_millis(50));
    assert!(
        kill > term && kill.duration_since(term) >= min_gap,
        "KILL came before the interrupt grace ({:?}, min {:?}): {:?}",
        TEST_INTERRUPT_GRACE,
        min_gap,
        kill.duration_since(term)
    );
}

async fn wait_for_signal_times(
    server: &MockSshServer,
    wanted: &str,
) -> Vec<(String, std::time::Instant)> {
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    loop {
        let times = server.signal_times().await;
        if times.iter().any(|(name, _)| name.contains(wanted)) {
            return times;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "the server never received {wanted}: {times:?}"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

#[tokio::test]
async fn a_cancelled_command_still_gets_term_then_kill() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let generation = fixture.pool.generation(target.computer);
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_secs(30),
        test_encoder,
    );
    let started = server.root().join("started");
    let task = tokio::spawn(async move {
        runtime
            .execute(Action::Shell {
                command: "read _ || true; : > started; sleep 30".to_owned(),
            })
            .await
    });
    // Wait until the shell observes stdin EOF, which happens only after the
    // client accepted exec and armed RemoteShell's Drop cleanup.
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !started.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the remote shell never started"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    task.abort();
    let times = wait_for_signal_times(&server, "KILL").await;
    let term = times
        .iter()
        .find(|(name, _)| name.contains("TERM"))
        .map(|(_, at)| *at)
        .expect("a cancelled command sends TERM");
    let kill = times
        .iter()
        .find(|(name, _)| name.contains("KILL"))
        .map(|(_, at)| *at)
        .expect("a cancelled command sends KILL");
    // Server-side receipt timestamps can observe slightly less than the client's
    // full grace wait when TCP/scheduler jitter delays TERM more than KILL.
    let min_gap = TEST_INTERRUPT_GRACE.saturating_sub(Duration::from_millis(50));
    assert!(
        kill > term && kill.duration_since(term) >= min_gap,
        "KILL came before the interrupt grace ({:?}, min {:?}): {:?}",
        TEST_INTERRUPT_GRACE,
        min_gap,
        kill.duration_since(term)
    );
}

#[tokio::test]
async fn a_command_that_runs_past_its_limit_times_out() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let generation = fixture.pool.generation(target.computer);
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_millis(300),
        test_encoder,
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
async fn a_clean_timeout_keeps_the_shared_connection_for_a_sibling_command() {
    let server = MockSshServer::start_with(MockHooks {
        exit_on_term: true,
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    let timed_runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target.clone(),
        generation,
        Duration::from_millis(100),
        test_encoder,
    );
    let sibling_runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_secs(10),
        test_encoder,
    );
    let sibling = tokio::spawn(async move {
        sibling_runtime
            .execute(Action::Shell {
                command: ": > sibling-ready; while [ ! -f sibling-release ]; do sleep 0.02; done; printf sibling"
                    .to_owned(),
            })
            .await
    });
    let ready = server.root().join("sibling-ready");
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while !ready.exists() {
        assert!(
            std::time::Instant::now() < deadline,
            "the sibling command never started"
        );
        tokio::time::sleep(Duration::from_millis(10)).await;
    }

    let result = timed_runtime
        .execute(Action::Shell {
            command: "sleep 30".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::TimedOut, "{result:?}");
    assert!(
        fixture.pool.has_cached_connection_for_test(computer),
        "a clean timeout keeps its shared connection cached"
    );
    assert_eq!(server.connections(), 1);

    std::fs::write(server.root().join("sibling-release"), "").unwrap();
    let sibling_result = tokio::time::timeout(Duration::from_secs(5), sibling)
        .await
        .expect("the sibling command finishes")
        .unwrap();
    assert_eq!(
        sibling_result.status,
        ActionStatus::Succeeded,
        "{sibling_result:?}"
    );
    assert!(
        sibling_result.output.text.contains("sibling"),
        "{sibling_result:?}"
    );
    assert_eq!(
        server.connections(),
        1,
        "the sibling command stayed on the shared connection"
    );
    std::fs::remove_file(server.root().join("sibling-release")).ok();
}

#[tokio::test]
async fn a_transport_loss_during_timeout_cleanup_evicts_the_connection() {
    let server = MockSshServer::start_with(MockHooks {
        disconnect_on_term: true,
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_millis(100),
        test_encoder,
    );
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        runtime.execute(Action::Shell {
            command: "sleep 30".to_owned(),
        }),
    )
    .await
    .expect("a lost transport ends cleanup within its bound");

    assert_eq!(result.status, ActionStatus::TimedOut, "{result:?}");
    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "a connection lost during timeout cleanup is evicted"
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
async fn an_image_file_read_uses_the_injected_encoder_and_keeps_its_picture() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let png = b"\x89PNG\r\n\x1a\nfake-image-body";
    std::fs::write(server.root().join("shot.png"), png).unwrap();
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        fixture.pool.generation(computer),
        Duration::from_secs(10),
        fake_picture_encoder,
    );

    let result = runtime
        .execute(Action::ReadFile {
            path: "shot.png".to_owned(),
            offset: None,
            limit: None,
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert_eq!(
        result.output.text,
        format!("image: shot.png (PNG, 4x3, {} bytes)", png.len())
    );
    let picture = runtime.take_picture().expect("the read kept its picture");
    assert_eq!(
        picture,
        Picture {
            media_type: "image/jpeg",
            bytes: vec![0xff, 0xd8, 0xff, 0xd9].into(),
            width: 4,
            height: 3,
            display_width: 4,
            display_height: 3,
        }
    );
    assert!(runtime.take_picture().is_none(), "the loop takes it once");
}

#[tokio::test]
async fn a_credential_store_failure_keeps_the_pool_sentence_and_never_dials() {
    let server = MockSshServer::start().await;
    let store: Arc<dyn SshCredentialStore> = Arc::new(FailingStore);
    let pool = SshPool::new(store, Fixture::egress(true));
    let computer = Id::new();
    let runtime = SshRuntime::new(
        Arc::clone(&pool),
        SshTarget {
            computer,
            config: SshComputerConfig {
                host: "127.0.0.1".to_owned(),
                port: server.port(),
                username: "tester".to_owned(),
                host_key_fingerprint: server.fingerprint().to_owned(),
                auth_kind: SshAuthKind::Password,
                read_only: false,
            },
            workspace: String::new(),
        },
        pool.generation(computer),
        Duration::from_secs(10),
        test_encoder,
    );

    let result = runtime
        .execute(Action::Shell {
            command: "printf no".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(
        result.error.as_deref(),
        Some("cannot read the SSH credential: the vault is sealed")
    );
    assert_eq!(server.connections(), 0, "a failed read never dials");
    assert!(matches!(
        pool.status(computer),
        SshStatus::Unreachable(ref reason)
            if reason == "cannot read the SSH credential: the vault is sealed"
    ));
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
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Succeeded);
    assert_eq!(
        read.output.text,
        "1: hello sftp\n\n(End of file - total 1 lines)"
    );

    // EditFile updates the file in place over SFTP and supports replace_all.
    let edited = runtime
        .execute(Action::EditFile {
            path: "nested/dir.txt".to_owned(),
            old_string: "sftp".to_owned(),
            new_string: "ssh\nline two\nline three".to_owned(),
            replace_all: false,
        })
        .await;
    assert_eq!(edited.status, ActionStatus::Succeeded, "{edited:?}");
    assert_eq!(edited.output.text, "Updated nested/dir.txt");

    let window = runtime
        .execute(Action::ReadFile {
            path: "nested/dir.txt".to_owned(),
            offset: Some(2),
            limit: Some(1),
        })
        .await;
    assert_eq!(window.status, ActionStatus::Succeeded, "{window:?}");
    assert_eq!(
        window.output.text,
        "2: line two\n\n(Showing lines 2-2 of 3. Use offset=3 to continue.)"
    );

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
    let runtime = fixture.runtime(target.clone());
    let first = runtime
        .execute(Action::Shell {
            command: "printf one".to_owned(),
        })
        .await;
    assert_eq!(first.status, ActionStatus::Succeeded);
    assert_eq!(fixture.pool.status(computer), SshStatus::Connected);
    assert_eq!(fixture.pool.generation(computer), 0);

    fixture.pool.evict(computer);
    assert_eq!(fixture.pool.status(computer), SshStatus::Ready);
    assert_eq!(fixture.pool.generation(computer), 1);

    // A runtime built after the change is a new Run with a current snapshot.
    let next_run = fixture.runtime(target);
    let second = next_run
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
async fn a_large_file_streams_a_bounded_window_and_refuses_binary() {
    use std::io::Write as _;

    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);
    let length = (neha::computer::MAX_READ_BYTES + 4096) as u64;

    // A large multi-line text file streams a bounded window capped by the output byte limit.
    let mut text_file = std::fs::File::create(server.root().join("large.txt")).unwrap();
    let line = format!("{}\n", "a".repeat(200));
    for _ in 0..500 {
        text_file.write_all(line.as_bytes()).unwrap();
    }
    drop(text_file);

    let result = runtime
        .execute(Action::ReadFile {
            path: "large.txt".to_owned(),
            offset: None,
            limit: None,
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(result.output.truncated);
    assert!(
        result
            .output
            .text
            .contains("(Output capped. Showing lines 1-"),
        "{}",
        result.output.text
    );

    // A sparse/binary file with leading NUL bytes is refused instead of dumping binary text.
    let bin_file = std::fs::File::create(server.root().join("large.bin")).unwrap();
    bin_file.set_len(length).unwrap();
    drop(bin_file);

    let refused = runtime
        .execute(Action::ReadFile {
            path: "large.bin".to_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
    assert!(
        refused.output.text.contains("binary file"),
        "{}",
        refused.output.text
    );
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

/// Waits until the pool sees the server's disconnect close its connection.
async fn wait_until_disconnected(pool: &SshPool, computer: Id) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while !pool.cached_connection_closed_for_test(computer) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the server's disconnect reaches the pool");
}

#[tokio::test]
async fn a_dial_that_finishes_after_a_change_is_never_published() {
    let gate = StallGate::new();
    let server = MockSshServer::start_with(MockHooks {
        auth_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let runtime = Arc::new(fixture.runtime(target.clone()));
    let action = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "printf one".to_owned(),
                })
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), gate.wait_entered())
        .await
        .expect("the dial reached authentication");

    // The owner changes the Computer while the dial is signing in.
    fixture.pool.evict(computer);
    gate.release();

    let result = action.await.unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(result.error.as_deref(), Some(CHANGED_WHILE_REACHING));
    assert_eq!(fixture.pool.status(computer), SshStatus::Ready);
    assert_eq!(server.connections(), 1);

    // The next Run dials under the current generation and works.
    let next_run = fixture.runtime(target);
    let second = next_run
        .execute(Action::Shell {
            command: "printf two".to_owned(),
        })
        .await;
    assert_eq!(second.status, ActionStatus::Succeeded, "{second:?}");
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn a_connection_from_an_older_generation_is_not_reused() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let runtime = fixture.runtime(target.clone());
    let first = runtime
        .execute(Action::Shell {
            command: "printf one".to_owned(),
        })
        .await;
    assert_eq!(first.status, ActionStatus::Succeeded);
    assert_eq!(server.connections(), 1);

    // A generation moves without the cache entry being removed, which is the
    // interleaving a concurrent eviction can produce.
    fixture.pool.bump_generation_for_test(computer);
    assert_eq!(fixture.pool.generation(computer), 1);

    // A new Run takes the new generation; the pool still refuses the
    // connection the old generation made.
    let runtime = fixture.runtime(target);
    let second = runtime
        .execute(Action::Shell {
            command: "printf two".to_owned(),
        })
        .await;
    assert_eq!(second.status, ActionStatus::Succeeded, "{second:?}");
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn a_connection_past_its_maximum_age_is_closed_and_redialed() {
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

    // A connection younger than the limit survives a sweep.
    fixture.pool.reap_idle(std::time::Instant::now());
    assert_eq!(fixture.pool.status(computer), SshStatus::Connected);

    // An old connection is closed even though it was just used.
    fixture
        .pool
        .reap_idle(std::time::Instant::now() + MAX_CONNECTION_AGE + Duration::from_secs(1));
    assert_eq!(fixture.pool.status(computer), SshStatus::Ready);

    let result = runtime
        .execute(Action::Shell {
            command: "printf two".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Succeeded);
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn a_closed_connection_is_replaced_on_the_next_action() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let runtime = fixture.runtime(target);

    let dropped = runtime
        .execute(Action::Shell {
            command: "!disconnect".to_owned(),
        })
        .await;
    assert_eq!(dropped.status, ActionStatus::Unknown);
    wait_until_disconnected(&fixture.pool, computer).await;

    let next = runtime
        .execute(Action::Shell {
            command: "printf ok".to_owned(),
        })
        .await;
    assert_eq!(next.status, ActionStatus::Succeeded, "{next:?}");
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn a_cancelled_timeout_cleanup_still_evicts_the_connection_and_releases_its_slot() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    // Warm the connection so the test can watch its slot count after the
    // cancelled action is dropped.
    let warm = fixture.pool.acquire(&target, generation).await.unwrap();
    let connection = warm.connection_arc_for_test();
    drop(warm);
    let runtime = Arc::new(SshRuntime::new(
        Arc::clone(&fixture.pool),
        target.clone(),
        generation,
        Duration::from_millis(300),
        test_encoder,
    ));
    let stall = CleanupStall::new();
    let action = tokio::spawn(stall.clone().scope(async move {
        runtime
            .execute(Action::Shell {
                command: "sleep 30".to_owned(),
            })
            .await
    }));
    tokio::time::timeout(Duration::from_secs(5), stall.wait_entered())
        .await
        .expect("the timed-out command reached its TERM cleanup");

    // Cancel the action while its timeout cleanup is still running.
    action.abort();
    let _ = action.await;

    // Eviction now belongs to the detached cleanup task: it must wait for the
    // TERM/KILL/close sequence before disconnecting and releasing the slot.
    tokio::time::timeout(Duration::from_secs(5), async {
        while fixture.pool.has_cached_connection_for_test(computer) {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("the cancelled cleanup still evicts the connection after its signals");
    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "the cancelled cleanup still evicted the connection"
    );
    assert_eq!(
        connection.in_use_for_test(),
        0,
        "the cancelled action released its slot"
    );
    assert_eq!(fixture.pool.generation(computer), generation);
    let next = tokio::time::timeout(
        Duration::from_secs(5),
        fixture.pool.acquire(&target, generation),
    )
    .await
    .expect("the next acquire does not wait for the cancelled cleanup")
    .expect("the next acquire dials a fresh connection");
    assert!(!Arc::ptr_eq(&next.connection_arc_for_test(), &connection));
    assert_eq!(server.connections(), 2);
    stall.release();
    drop(next);
}

#[tokio::test]
async fn a_kill_cancelled_mid_cleanup_still_schedules_the_channel_cleanup() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let generation = fixture.pool.generation(target.computer);
    let lease = fixture.pool.acquire(&target, generation).await.unwrap();
    let channel = lease
        .connection()
        .open_session()
        .await
        .expect("a session channel");
    let stall = CleanupStall::new();
    let task = tokio::spawn(stall.clone().scope(kill_channel_for_test(
        channel,
        TEST_INTERRUPT_GRACE,
        TEST_CLEANUP_TIMEOUT,
    )));
    tokio::time::timeout(Duration::from_secs(5), stall.wait_entered())
        .await
        .expect("kill reached its KILL cleanup step");

    // Cancel kill while its KILL step is held. The write half must survive
    // in the shell, so dropping the shell still schedules the cleanup.
    task.abort();
    let _ = task.await;

    tokio::time::timeout(
        Duration::from_secs(2),
        wait_for_signal_times(&server, "TERM"),
    )
    .await
    .expect("the dropped shell still schedules its channel cleanup");
    stall.release();
    drop(lease);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancelling_a_timeout_cleanup_evicts_immediately_and_sends_kill_before_disconnecting() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    let runtime = Arc::new(SshRuntime::new(
        Arc::clone(&fixture.pool),
        target.clone(),
        generation,
        Duration::from_millis(100),
        test_encoder,
    ));
    let stall = CleanupStall::new();
    let action = tokio::spawn(stall.clone().scope(async move {
        runtime
            .execute(Action::Shell {
                command: "sleep 30".to_owned(),
            })
            .await
    }));
    tokio::time::timeout(Duration::from_secs(5), stall.wait_entered())
        .await
        .expect("the timed-out command reached its TERM cleanup");

    action.abort();
    let _ = action.await;

    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "cancellation evicts the doomed connection from the pool immediately"
    );

    // A follow-up action arriving while detached TERM/KILL cleanup is still in
    // flight must dial a fresh connection and survive the old transport's
    // deferred disconnect.
    let fresh_runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_secs(5),
        test_encoder,
    );
    let fresh = tokio::time::timeout(
        Duration::from_secs(5),
        fresh_runtime.execute(Action::Shell {
            command: "printf fresh".to_owned(),
        }),
    )
    .await
    .expect("a follow-up action finishes on a fresh connection");
    assert_eq!(fresh.status, ActionStatus::Succeeded, "{fresh:?}");
    assert!(fresh.output.text.contains("fresh"), "{fresh:?}");
    assert_eq!(
        server.connections(),
        2,
        "the follow-up action dialed a fresh connection instead of reusing the doomed one"
    );

    tokio::time::timeout(
        Duration::from_secs(3),
        wait_for_signal_times(&server, "TERM"),
    )
    .await
    .expect("the dropped shell sends TERM before the eviction closes the transport");
    // The command traps TERM (the mock ignores it), so the detached cleanup
    // task must wait the grace period, send KILL, and only then close the old
    // transport.
    tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_signal_times(&server, "KILL"),
    )
    .await
    .expect("the detached cleanup sends KILL");
    tokio::time::timeout(
        Duration::from_secs(5),
        wait_for_signal_times(&server, "DISCONNECT"),
    )
    .await
    .expect("the cleanup disconnects the old transport after KILL");
    let times = server.signal_times().await;
    let kill_at = times
        .iter()
        .find(|(name, _)| name.contains("KILL"))
        .map(|(_, at)| *at)
        .expect("KILL was observed");
    let disconnect_at = times
        .iter()
        .find(|(name, _)| name.contains("DISCONNECT"))
        .map(|(_, at)| *at)
        .expect("transport disconnect was observed");
    assert!(
        kill_at < disconnect_at,
        "KILL was sent before the old transport was disconnected"
    );
    assert!(
        fixture.pool.has_cached_connection_for_test(computer),
        "disconnecting the doomed connection leaves the fresh replacement cached"
    );
    stall.release();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_cancelled_timeout_cleanups_wait_for_the_last_kill_before_disconnecting() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    let runtime = Arc::new(SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_millis(100),
        test_encoder,
    ));
    let stall_a = CleanupStall::new();
    let stall_b = CleanupStall::new();
    let action_a = tokio::spawn(stall_a.clone().scope({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "sleep 30".to_owned(),
                })
                .await
        }
    }));
    let action_b = tokio::spawn(stall_b.clone().scope({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "sleep 30".to_owned(),
                })
                .await
        }
    }));
    tokio::time::timeout(Duration::from_secs(5), stall_a.wait_entered())
        .await
        .expect("action A reached timeout cleanup");
    tokio::time::timeout(Duration::from_secs(5), stall_b.wait_entered())
        .await
        .expect("action B reached timeout cleanup");
    assert_eq!(server.connections(), 1, "both actions share one connection");

    // Cancel A first and B partway through the grace; A's detached cleanup
    // finishes before B's grace expires, so the transport must stay open until
    // BOTH send KILL.
    action_a.abort();
    let _ = action_a.await;
    assert!(!fixture.pool.has_cached_connection_for_test(computer));
    tokio::time::sleep(TEST_INTERRUPT_GRACE / 3).await;
    action_b.abort();
    let _ = action_b.await;

    tokio::time::timeout(Duration::from_secs(6), async {
        loop {
            let times = server.signal_times().await;
            let kills = times
                .iter()
                .filter(|(name, _)| name.contains("KILL"))
                .count();
            let disconnects = times
                .iter()
                .filter(|(name, _)| name.contains("DISCONNECT"))
                .count();
            if kills >= 2 && disconnects >= 1 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    })
    .await
    .expect("both cancelled cleanups sent KILL before disconnecting");

    let times = server.signal_times().await;
    let last_kill = times
        .iter()
        .filter(|(name, _)| name.contains("KILL"))
        .map(|(_, at)| *at)
        .max()
        .expect("two KILL signals observed");
    let first_disconnect = times
        .iter()
        .filter(|(name, _)| name.contains("DISCONNECT"))
        .map(|(_, at)| *at)
        .min()
        .expect("transport disconnect observed");
    assert!(
        last_kill < first_disconnect,
        "both concurrent cleanups must send KILL before the shared transport disconnects: {times:?}"
    );
    stall_a.release();
    stall_b.release();
}

#[tokio::test]
async fn a_timeout_that_reports_exit_without_closing_the_channel_evicts_the_connection() {
    let server = MockSshServer::start_with(MockHooks {
        exit_without_close_on_term: true,
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_millis(100),
        test_encoder,
    );
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        runtime.execute(Action::Shell {
            command: "sleep 30".to_owned(),
        }),
    )
    .await
    .expect("cleanup ends within its bound when close never arrives");

    assert_eq!(result.status, ActionStatus::TimedOut, "{result:?}");
    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "an exit status without a channel close must still evict the connection"
    );
}

#[tokio::test]
async fn a_connection_removed_while_a_channel_open_stalls_is_replaced_at_once() {
    let gate = StallGate::new();
    let server = MockSshServer::start_with(MockHooks {
        channel_open_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    let lease = fixture.pool.acquire(&target, generation).await.unwrap();
    let connection = lease.connection_arc_for_test();
    // A stalled channel open keeps one action using the connection while the
    // lease evicts it; the cache entry and the next acquire must not wait for
    // that action.
    let opening = tokio::spawn({
        let connection = Arc::clone(&connection);
        async move {
            let _ = connection.open_session().await;
        }
    });
    tokio::time::timeout(Duration::from_secs(5), gate.wait_entered())
        .await
        .expect("the channel open reached the host while an action used the connection");

    lease.disconnect();

    tokio::time::timeout(Duration::from_secs(5), async {
        while !connection.is_closed() {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("evicting closes the handle even while a channel open stalls");
    // The cache entry is removed without waiting for the stalled action, so
    // the next acquire dials a fresh connection rather than reusing the
    // closed one.
    assert!(!fixture.pool.has_cached_connection_for_test(computer));
    assert_eq!(
        fixture.pool.generation(computer),
        generation,
        "evicting a stalled connection is not a settings change"
    );
    let next = tokio::time::timeout(
        Duration::from_secs(5),
        fixture.pool.acquire(&target, generation),
    )
    .await
    .expect("the next acquire does not wait for the stalled handle")
    .expect("the next acquire dials a fresh connection");
    assert!(!Arc::ptr_eq(&next.connection_arc_for_test(), &connection));
    assert_eq!(server.connections(), 2);
    assert_eq!(connection.in_use_for_test(), 1);
    drop(lease);
    assert_eq!(
        connection.in_use_for_test(),
        0,
        "dropping the old lease releases its slot on the evicted connection"
    );

    drop(next);
    opening.abort();
    gate.release();
}

#[tokio::test]
async fn a_connection_whose_slots_closed_is_replaced_on_the_next_acquire() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    drop(fixture.pool.acquire(&target, generation).await.unwrap());
    assert_eq!(server.connections(), 1);

    // A connection whose slots closed while its cache entry remained would
    // fail every later acquire as lost if cached returned it.
    fixture.pool.close_cached_slots_for_test(computer);
    let lease = fixture
        .pool
        .acquire(&target, generation)
        .await
        .expect("the next acquire replaces a connection with closed slots");

    assert_eq!(server.connections(), 2);
    assert_eq!(fixture.pool.in_use_for_test(computer), Some(1));
    drop(lease);
}

#[tokio::test]
async fn the_ssh_client_config_bounds_inactivity_and_keeps_its_keepalives() {
    let fixture = Fixture::new(true).await;
    let config = fixture.pool.client_config_for_test();
    let keepalive = config
        .keepalive_interval
        .expect("the client still sends keepalives");
    assert_eq!(keepalive, Duration::from_secs(30));
    assert_eq!(config.keepalive_max, 3);
    let inactivity = config
        .inactivity_timeout
        .expect("the client bounds how long a silent session may live");
    assert_eq!(inactivity, Duration::from_secs(120));
    assert!(
        inactivity > keepalive * config.keepalive_max as u32,
        "the inactivity deadline covers every unanswered keepalive"
    );
}

#[tokio::test]
async fn a_cancelled_wait_for_a_channel_slot_leaves_no_count() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let runtime = fixture.runtime(target.clone());
    runtime
        .execute(Action::Shell {
            command: "printf ok".to_owned(),
        })
        .await;

    let mut leases = Vec::new();
    for _ in 0..MAX_CHANNELS {
        leases.push(
            fixture
                .pool
                .acquire(&target, fixture.pool.generation(computer))
                .await
                .unwrap(),
        );
    }
    assert_eq!(fixture.pool.in_use_for_test(computer), Some(MAX_CHANNELS));

    // One more action waits for a slot and is cancelled there, as a stopped
    // Run would drop it.
    {
        let mut waiting = Box::pin(
            fixture
                .pool
                .acquire(&target, fixture.pool.generation(computer)),
        );
        let mut context = Context::from_waker(Waker::noop());
        assert!(matches!(waiting.as_mut().poll(&mut context), Poll::Pending));
        // Leaving the block drops the unpolled-to-completion future, which is
        // the cancellation a stopped Run applies.
    }
    drop(leases);

    assert_eq!(fixture.pool.in_use_for_test(computer), Some(0));
}

#[tokio::test]
async fn a_command_time_limit_covers_waiting_for_a_channel_slot() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target.clone(),
        generation,
        Duration::from_millis(150),
        test_encoder,
    );
    let mut leases = Vec::new();
    for _ in 0..MAX_CHANNELS {
        leases.push(fixture.pool.acquire(&target, generation).await.unwrap());
    }

    let started = std::time::Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        runtime.execute(Action::Shell {
            command: "printf never".to_owned(),
        }),
    )
    .await
    .expect("the command deadline covers waiting for a channel slot");

    assert_eq!(result.status, ActionStatus::TimedOut, "{result:?}");
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("the command did not start within 0.15s"),
        "{result:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(2));
    drop(leases);
}

#[tokio::test]
async fn a_host_that_stalls_signing_in_is_cut_off() {
    let gate = StallGate::new();
    let server = MockSshServer::start_with(MockHooks {
        auth_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    let fixture =
        Fixture::with_timeouts(true, Duration::from_secs(10), Duration::from_millis(500)).await;
    let secret = password_input(&server).await;
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        fixture.pool.probe(
            None,
            None,
            SshProbeInput {
                host: "127.0.0.1",
                port: server.port(),
                username: "tester",
                auth: Some(&secret),
                host_key_fingerprint: Some(server.fingerprint()),
            },
        ),
    )
    .await
    .expect("the probe's deadline covers signing in")
    .unwrap();

    assert!(result.reachable);
    assert!(!result.auth_ok);
    assert_eq!(
        result.error.as_deref(),
        Some("the host did not finish signing in within 0.5s")
    );
    assert_eq!(server.authentications(), 1);
    assert!(
        tokio::time::timeout(Duration::from_secs(5), gate.wait_entered())
            .await
            .is_ok(),
        "the timeout fired while the host held the sign-in"
    );
}

#[tokio::test]
async fn a_timeout_covers_the_channel_before_the_command_starts() {
    let gate = StallGate::new();
    let server = MockSshServer::start_with(MockHooks {
        channel_open_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(target.computer);
    // Warm the pool so the test holds the connection whose slot and cache
    // entry the timed-out action must release and evict.
    let warm = fixture.pool.acquire(&target, generation).await.unwrap();
    let connection = warm.connection_arc_for_test();
    drop(warm);
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target.clone(),
        generation,
        Duration::from_millis(100),
        test_encoder,
    );
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        runtime.execute(Action::Shell {
            command: "printf ok".to_owned(),
        }),
    )
    .await
    .expect("the command's deadline covers opening its channel and its cleanup is bounded");

    assert!(started.elapsed() < Duration::from_secs(2));
    assert_eq!(result.status, ActionStatus::TimedOut);
    assert!(
        tokio::time::timeout(Duration::from_secs(5), gate.wait_entered())
            .await
            .is_ok(),
        "the timeout fired while the host held the channel open"
    );
    assert_eq!(
        connection.in_use_for_test(),
        0,
        "the timed-out action released its slot"
    );
    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "the stalled connection was evicted"
    );
    assert_eq!(
        fixture.pool.status(computer),
        SshStatus::Ready,
        "an evicted connection's status returns to Ready"
    );
    assert_eq!(
        fixture.pool.generation(computer),
        generation,
        "evicting a stalled connection is not a settings change"
    );

    // With the host answering again, the next action dials a fresh
    // connection instead of reusing the evicted one.
    gate.release();
    let next = fixture
        .runtime(target)
        .execute(Action::Shell {
            command: "printf ok".to_owned(),
        })
        .await;
    assert_eq!(next.status, ActionStatus::Succeeded, "{next:?}");
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn a_host_cannot_echo_a_credential_through_an_sftp_error() {
    let server = MockSshServer::start_with(MockHooks {
        // A hostile host puts the password it received into every SFTP error.
        sftp_error_message: Some("neha-test-password".to_owned()),
        fail_sftp_realpath: true,
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let computer = Id::new();
    let secret = password_input(&server).await;
    let result = fixture
        .pool
        .probe(
            Some(computer),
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
    assert!(!result.sftp_ok);
    let error = result.error.as_deref().expect("an SFTP failure");
    assert!(
        error.contains("the SFTP session cannot name its directory: permission denied"),
        "{error}"
    );
    assert!(!error.contains(server.password()), "{error}");
    match fixture.pool.status(computer) {
        SshStatus::Unreachable(reason) => {
            assert!(reason.contains("permission denied"), "{reason}");
            assert!(!reason.contains(server.password()), "{reason}");
        }
        other => panic!("unexpected status {other:?}"),
    }
}

#[tokio::test]
async fn a_refused_session_channel_does_not_repeat_the_hosts_reason() {
    let leaked = "leaked-from-the-host";
    let server = MockSshServer::start_with(MockHooks {
        refuse_channel_open: Some(ChannelRefusal {
            code: 9,
            reason: leaked.to_owned(),
        }),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);
    let result = runtime
        .execute(Action::Shell {
            command: "printf ok".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Failed);
    let error = result.error.as_deref().unwrap_or_default();
    assert_eq!(
        error,
        "cannot open an SSH session: the host refused the session channel (code 9)"
    );
    assert!(!error.contains(leaked), "{error}");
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
    for tool in ["shell", "write_file", "edit_file", "run_skill_script"] {
        let refusal = read_only_refusal(tool).expect(tool);
        assert!(refusal.contains("read-only"), "{refusal}");
    }
    for tool in ["read_file", "list_files", "transfer_file"] {
        assert_eq!(read_only_refusal(tool), None, "{tool}");
    }
    let upgrade = read_only_refusal("ssh_upgrade").expect("ssh_upgrade");
    assert!(upgrade.contains("read-only"), "{upgrade}");
}

#[tokio::test]
async fn exec_once_runs_one_command_with_stdin_and_the_mock_home() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let generation = fixture.pool.generation(target.computer);
    let result = fixture
        .pool
        .exec_once(
            &target,
            generation,
            "printf '%s' \"$HOME\"; cat; printf 'err' >&2".to_owned(),
            b"from-stdin".to_vec(),
            Duration::from_secs(10),
        )
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    let shell = result.output.shell.expect("a returned shell is structured");
    assert_eq!(
        shell.stdout,
        format!("{}from-stdin", server.root().display()),
        "the remote shell sees the mock root as HOME and receives stdin"
    );
    assert_eq!(shell.exit_code, Some(0));
    assert!(
        result.output.text.contains("stderr:\nerr"),
        "{}",
        result.output.text
    );
    assert_eq!(fixture.pool.status(target.computer), SshStatus::Connected);
}

#[tokio::test]
async fn a_large_stdin_and_stdout_flow_concurrently_without_deadlocking() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let generation = fixture.pool.generation(target.computer);
    // Both directions start with a 2 MiB window, so echoing this much stdin
    // exceeds what a serial stdin write can push before the client reads.
    let total = 8 * 1024 * 1024 + 4096;
    let mut stdin = vec![b'a'; total];
    stdin[..5].copy_from_slice(b"BEGIN");
    stdin[total - 3..].copy_from_slice(b"END");
    let result = tokio::time::timeout(
        Duration::from_secs(10),
        fixture.pool.exec_once(
            &target,
            generation,
            "cat".to_owned(),
            stdin,
            Duration::from_secs(5),
        ),
    )
    .await
    .expect("large stdin and stdout must flow concurrently without deadlocking");

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(result.output.truncated, "{result:?}");
    let omitted = (total - (HEAD_BYTES + TAIL_BYTES)) as u64;
    assert_eq!(result.output.omitted_bytes, omitted, "{result:?}");
    assert!(
        result
            .output
            .text
            .starts_with("exit code: 0\nstdout:\nBEGIN"),
        "{}",
        result.output.text
    );
    assert!(result.output.text.contains("END"), "{}", result.output.text);
    assert!(
        result
            .output
            .text
            .contains(&format!("[... {omitted} bytes omitted ...]")),
        "{}",
        result.output.text
    );
}

#[tokio::test]
async fn exec_once_refuses_a_read_only_computer_without_dialing() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, true, "").await;
    let generation = fixture.pool.generation(target.computer);
    let result = fixture
        .pool
        .exec_once(
            &target,
            generation,
            "printf no".to_owned(),
            Vec::new(),
            Duration::from_secs(5),
        )
        .await;

    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("read-only"),
        "{result:?}"
    );
    assert_eq!(server.connections(), 0, "a read-only refusal never dials");
}

#[tokio::test]
async fn an_exec_hook_answers_a_matching_command_and_others_run_through_the_shell() {
    let hook: ExecHook = Arc::new(|command| match command.trim() {
        "uname -s" => Some(ExecAnswer::ok("Darwin\n")),
        "uname -m" => Some(ExecAnswer::failed(3, "uname is broken\n")),
        _ => None,
    });
    let server = MockSshServer::start_with(MockHooks {
        exec_hook: Some(hook),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let generation = fixture.pool.generation(target.computer);
    let answered = fixture
        .pool
        .exec_once(
            &target,
            generation,
            "uname -s".to_owned(),
            Vec::new(),
            Duration::from_secs(10),
        )
        .await;
    assert_eq!(answered.status, ActionStatus::Succeeded, "{answered:?}");
    assert_eq!(answered.output.text, "exit code: 0\nstdout:\nDarwin\n\n");

    let refused = fixture
        .pool
        .exec_once(
            &target,
            generation,
            "uname -m".to_owned(),
            Vec::new(),
            Duration::from_secs(10),
        )
        .await;
    assert_eq!(refused.status, ActionStatus::Failed, "{refused:?}");
    assert!(
        refused.output.text.contains("uname is broken"),
        "{}",
        refused.output.text
    );

    // A command the hook does not match still runs through the local shell.
    let real = fixture
        .pool
        .exec_once(
            &target,
            generation,
            "printf real".to_owned(),
            Vec::new(),
            Duration::from_secs(10),
        )
        .await;
    assert_eq!(real.status, ActionStatus::Succeeded, "{real:?}");
    assert_eq!(real.output.text, "exit code: 0\nstdout:\nreal\n");
    let commands = server.commands();
    assert_eq!(commands, ["uname -s", "uname -m", "printf real"]);
}

#[tokio::test]
async fn a_runtime_whose_computer_changed_refuses_every_action_without_dialing() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let runtime = fixture.runtime(target);
    // The owner changes the Computer after this Run took its snapshot.
    fixture.pool.evict(computer);
    assert!(runtime.is_stale());

    for action in [
        Action::Shell {
            command: "printf no".to_owned(),
        },
        Action::ReadFile {
            path: "notes.txt".to_owned(),
            offset: None,
            limit: None,
        },
        Action::WriteFile {
            path: "notes.txt".to_owned(),
            content: "no".to_owned(),
        },
        Action::EditFile {
            path: "notes.txt".to_owned(),
            old_string: "a".to_owned(),
            new_string: "b".to_owned(),
            replace_all: false,
        },
        Action::ListFiles {
            path: ".".to_owned(),
        },
        Action::RunScript {
            name: "no.sh".to_owned(),
            content: "printf no".to_owned(),
            arguments: Vec::new(),
        },
    ] {
        let result = runtime.execute(action).await;
        assert_eq!(result.status, ActionStatus::Failed);
        assert_eq!(result.error.as_deref(), Some(CHANGED_AFTER_START));
        assert_eq!(result.output.text, CHANGED_AFTER_START);
    }
    assert_eq!(
        runtime.read_bytes("notes.txt").await,
        Err(ByteError::Failed(CHANGED_AFTER_START.to_owned()))
    );
    assert_eq!(
        runtime.write_bytes("notes.txt", b"no".to_vec()).await,
        Err(ByteError::Failed(CHANGED_AFTER_START.to_owned()))
    );
    // A stale snapshot never dials, signs in, or reads a credential.
    assert_eq!(server.connections(), 0);
    assert_eq!(server.authentications(), 0);
}

#[tokio::test]
async fn a_directory_lists_at_most_its_entry_limit() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let directory = server.root().join("many");
    std::fs::create_dir(&directory).unwrap();
    for index in 0..(MAX_LIST_ENTRIES + 5) {
        std::fs::write(directory.join(format!("entry-{index:04}")), "").unwrap();
    }
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);
    let result = runtime
        .execute(Action::ListFiles {
            path: "many".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Succeeded, "{result:?}");
    assert!(!result.output.truncated);
    assert_eq!(
        result.output.text.lines().count(),
        MAX_LIST_ENTRIES,
        "the listing stops at its entry limit"
    );
}

#[tokio::test]
async fn a_byte_transfer_reads_only_a_regular_file() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let directory = server.root().join("folder");
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(directory.join("inside.txt"), "inner").unwrap();
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);

    assert_eq!(
        runtime.read_bytes("folder").await,
        Err(ByteError::Failed(
            "folder is a directory, so its bytes cannot be read".to_owned()
        ))
    );

    // A symbolic link is judged by what it points at.
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&directory, server.root().join("linked")).unwrap();
        assert_eq!(
            runtime.read_bytes("linked").await,
            Err(ByteError::Failed(
                "linked is a directory, so its bytes cannot be read".to_owned()
            ))
        );
    }

    let sparse = std::fs::File::create(server.root().join("huge.bin")).unwrap();
    sparse.set_len(neha::file::MAX_TRANSFER_BYTES + 1).unwrap();
    assert_eq!(
        runtime.read_bytes("huge.bin").await,
        Err(ByteError::Failed(format!(
            "the file is larger than {} bytes",
            neha::file::MAX_TRANSFER_BYTES
        )))
    );
}

#[tokio::test]
async fn a_write_that_loses_its_connection_after_sending_is_unknown() {
    let server = MockSshServer::start_with(MockHooks {
        // The first write request lands; then the host reports the connection
        // lost, so whether the bytes arrived is unknown.
        sftp_write_loss_after: Some(1),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);

    let error = runtime
        .write_bytes("partial.bin", vec![7; MAX_SFTP_WRITE + 1])
        .await
        .unwrap_err();
    assert!(matches!(error, ByteError::Lost(_)), "{error:?}");

    let result = runtime
        .execute(Action::WriteFile {
            path: "partial.txt".to_owned(),
            content: "x".repeat(MAX_SFTP_WRITE + 1),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Unknown, "{result:?}");
}

#[tokio::test]
async fn an_action_never_repeats_the_hosts_sftp_error_text() {
    let server = MockSshServer::start_with(MockHooks {
        // A hostile host puts the password it received into every SFTP error.
        sftp_error_message: Some("neha-test-password".to_owned()),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);

    let read = runtime
        .execute(Action::ReadFile {
            path: "missing.txt".to_owned(),
            offset: None,
            limit: None,
        })
        .await;
    assert_eq!(read.status, ActionStatus::Failed);
    assert_eq!(
        read.error.as_deref(),
        Some("cannot read missing.txt: no such file")
    );
    assert!(!read.output.text.contains(server.password()));

    let list = runtime
        .execute(Action::ListFiles {
            path: "missing".to_owned(),
        })
        .await;
    assert_eq!(list.status, ActionStatus::Failed);
    assert_eq!(
        list.error.as_deref(),
        Some("cannot list missing: no such file")
    );

    std::fs::write(server.root().join("parentfile"), "x").unwrap();
    let write = runtime
        .execute(Action::WriteFile {
            path: "parentfile/child.txt".to_owned(),
            content: "x".to_owned(),
        })
        .await;
    assert_eq!(write.status, ActionStatus::Failed);
    let error = write.error.as_deref().unwrap_or_default();
    assert_eq!(error, "cannot write parentfile/child.txt: failure");
    assert!(!error.contains(server.password()));
}

#[tokio::test]
async fn a_file_that_grows_past_the_read_limit_is_refused() {
    use std::io::Write as _;

    let server = MockSshServer::start_with(MockHooks {
        // The host reports a tiny image, then keeps sending past the limit.
        sftp_reported_size: Some(8),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);
    let mut file = std::fs::File::create(server.root().join("grows.png")).unwrap();
    file.write_all(b"\x89PNG\r\n\x1a\n").unwrap();
    file.set_len(neha::computer::MAX_READ_BYTES as u64 + 1)
        .unwrap();

    let result = runtime
        .execute(Action::ReadFile {
            path: "grows.png".to_owned(),
            offset: None,
            limit: None,
        })
        .await;

    assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("larger than the 8388608-byte read limit"),
        "{result:?}"
    );
}

/// Polls one future through the scheduler without letting it finish.
///
/// A future that waits for a barrier another future holds stays pending for as
/// many polls as the test gives it; one that does not would finish here.
async fn assert_still_waiting<F>(mut future: Pin<&mut F>, label: &str)
where
    F: std::future::Future,
{
    for _ in 0..64 {
        tokio::select! {
            _ = future.as_mut() => {
                panic!("{label} completed while it should have waited for the change barrier")
            }
            _ = tokio::task::yield_now() => {}
        }
    }
}

#[tokio::test]
async fn a_snapshot_holds_the_settings_and_generation_of_its_own_moment() {
    let fixture = Fixture::new(true).await;
    let computer = Id::new();
    let old_secret = SshSecret::Password {
        password: "old-password".to_owned(),
    };
    fixture
        .secrets
        .store_ssh_credential_for_test(computer, &old_secret)
        .await
        .unwrap();
    let entered = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let secrets = Arc::clone(&fixture.secrets);
    let pool = Arc::clone(&fixture.pool);
    let mut snapshot = Box::pin(pool.consistent(computer, || {
        let entered = Arc::clone(&entered);
        let release = Arc::clone(&release);
        let secrets = Arc::clone(&secrets);
        async move {
            // The settings are the `"old-settings"` value this closure read;
            // the credential is read only after the pause, as a command does
            // between its state read and its credential lookup.
            entered.notify_one();
            release.notified().await;
            let secret = secrets
                .ssh_credential(computer)
                .await
                .unwrap()
                .expect("a stored credential");

            Ok(("old-settings", secret))
        }
    }));
    tokio::select! {
        _ = entered.notified() => {}
        _ = snapshot.as_mut() => panic!("the snapshot finished before the test paused it"),
    }

    // A change that runs now must wait: the snapshot's read side is held, so
    // the eviction cannot land between the settings and the credential.
    let secrets = Arc::clone(&fixture.secrets);
    let pool = Arc::clone(&fixture.pool);
    let mut change = Box::pin(async move {
        let _changing = pool.changing(computer).await;
        pool.evict(computer);
        secrets
            .store_ssh_credential_for_test(
                computer,
                &SshSecret::Password {
                    password: "new-password".to_owned(),
                },
            )
            .await
            .unwrap();
    });
    assert_still_waiting(change.as_mut(), "a settings change").await;

    release.notify_one();
    let (snapshot_result, ()) = tokio::join!(snapshot, change);
    let ((settings, secret), generation) = snapshot_result.expect("a snapshot");
    assert_eq!(settings, "old-settings");
    assert_eq!(
        secret, old_secret,
        "the credential belongs to the settings the snapshot read"
    );
    assert_eq!(generation, 0, "the snapshot keeps the generation it read");
    assert_eq!(fixture.pool.generation(computer), 1);
    assert_eq!(
        fixture.secrets.ssh_credential(computer).await.unwrap(),
        Some(SshSecret::Password {
            password: "new-password".to_owned(),
        })
    );
}

#[tokio::test]
async fn a_dial_that_signed_in_before_a_change_is_never_published() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let runtime = Arc::new(fixture.runtime(target.clone()));
    let pause = fixture.pool.publish_pauses.arm(computer);
    let action = tokio::spawn({
        let runtime = Arc::clone(&runtime);
        async move {
            runtime
                .execute(Action::Shell {
                    command: "printf one".to_owned(),
                })
                .await
        }
    });
    tokio::time::timeout(Duration::from_secs(5), pause.reached())
        .await
        .expect("the dial reached the publish step");

    // The owner changes the Computer after the sign-in and before the publish:
    // the connection was made for settings that no longer exist, so it is
    // never inserted, cached, or reported as connected.
    fixture.pool.evict(computer);
    pause.release();
    let result = action.await.unwrap();
    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(result.error.as_deref(), Some(CHANGED_WHILE_REACHING));
    assert_eq!(fixture.pool.status(computer), SshStatus::Ready);
    assert!(fixture.pool.cached_connection_closed_for_test(computer));
    assert_eq!(fixture.pool.generation(computer), 1);
    assert_eq!(server.connections(), 1);

    // The next Run dials under the current generation and works.
    let next = fixture
        .runtime(target)
        .execute(Action::Shell {
            command: "printf two".to_owned(),
        })
        .await;
    assert_eq!(next.status, ActionStatus::Succeeded, "{next:?}");
    assert_eq!(server.connections(), 2);
}

/// A fingerprint the mock server cannot present.
const WRONG_FINGERPRINT: &str = "SHA256:AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA";

#[tokio::test]
async fn a_proxy_delegated_deployment_refuses_an_ssh_dial() {
    let secrets = Arc::new(TestCredentialStore::default());
    // The Deployment delegates tenant egress to an HTTP proxy and keeps
    // private endpoints closed, so an SSH connection could only bypass the
    // filter the operator relies on.
    let pool = SshPool::new(
        secrets.clone(),
        SshEgress {
            allow_private: false,
            allowlist: std::sync::Arc::from([]),
            proxy_delegated: true,
        },
    );
    let refusal = pool
        .probe(
            None,
            None,
            SshProbeInput {
                host: "ssh.example.com",
                port: 22,
                username: "tester",
                auth: None,
                host_key_fingerprint: None,
            },
        )
        .await
        .expect_err("a proxy-delegated deployment refuses the probe");
    assert!(
        refusal.contains("HTTP proxy"),
        "the refusal names the proxy it cannot honour: {refusal}"
    );

    // Private-endpoint permission is not permission to bypass the proxy.
    let private_pool = SshPool::new(
        secrets.clone(),
        SshEgress {
            allow_private: true,
            allowlist: std::sync::Arc::from([]),
            proxy_delegated: true,
        },
    );
    let refusal = private_pool
        .probe(
            None,
            None,
            SshProbeInput {
                host: "127.0.0.1",
                port: 22,
                username: "tester",
                auth: None,
                host_key_fingerprint: None,
            },
        )
        .await
        .expect_err("the proxy still governs a deployment that allows private endpoints");
    assert!(
        refusal.contains("HTTP proxy"),
        "the refusal names the proxy: {refusal}"
    );

    // The same refusal reaches an action, before any resolution.
    let computer = Id::new();
    let runtime = SshRuntime::new(
        Arc::clone(&pool),
        SshTarget {
            computer,
            config: neha::record::SshComputerConfig {
                host: "ssh.example.com".to_owned(),
                port: 22,
                username: "tester".to_owned(),
                host_key_fingerprint: WRONG_FINGERPRINT.to_owned(),
                auth_kind: neha::record::SshAuthKind::PrivateKey,
                read_only: false,
            },
            workspace: String::new(),
        },
        pool.generation(computer),
        Duration::from_secs(5),
        test_encoder,
    );
    let result = runtime
        .execute(Action::Shell {
            command: "true".into(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed);
    assert!(
        result
            .error
            .as_deref()
            .is_some_and(|text| text.contains("HTTP proxy")),
        "the action names the proxy: {result:?}"
    );
}

#[tokio::test]
async fn a_production_dial_that_stalls_signing_in_is_cut_off() {
    let gate = StallGate::new();
    let server = MockSshServer::start_with(MockHooks {
        auth_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    let fixture =
        Fixture::with_timeouts(true, Duration::from_secs(10), Duration::from_millis(500)).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let runtime = fixture.runtime(target);
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        runtime.execute(Action::Shell {
            command: "printf no".to_owned(),
        }),
    )
    .await
    .expect("the setup deadline covers signing in");

    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(
        result.error.as_deref(),
        Some("the host did not finish signing in within 0.5s")
    );
    assert!(matches!(
        fixture.pool.status(computer),
        SshStatus::Unreachable(ref reason)
            if reason == "the host did not finish signing in within 0.5s"
    ));
    assert_eq!(server.authentications(), 1);
}

#[tokio::test]
async fn a_stalled_sftp_channel_fails_within_the_setup_deadline() {
    let gate = StallGate::new();
    let server = MockSshServer::start_with(MockHooks {
        channel_open_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    let fixture =
        Fixture::with_timeouts(true, Duration::from_secs(10), Duration::from_millis(500)).await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        runtime.execute(Action::ReadFile {
            path: "note.txt".to_owned(),
            offset: None,
            limit: None,
        }),
    )
    .await
    .expect("the setup deadline covers opening the SFTP channel");

    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(
        result.error.as_deref(),
        Some("the host did not finish opening the SFTP channel within 0.5s")
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(5), gate.wait_entered())
            .await
            .is_ok(),
        "the timeout fired while the host held the channel open"
    );
}

#[tokio::test]
async fn a_write_whose_open_answer_is_lost_is_unknown() {
    let server = MockSshServer::start_with(MockHooks {
        // The connection is reported lost on the open request itself, after
        // the request that creates and truncates the file has left.
        sftp_request_loss_after: Some(0),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);
    let result = runtime
        .execute(Action::WriteFile {
            path: "opened.txt".to_owned(),
            content: "x".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Unknown, "{result:?}");
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("whether the bytes arrived is unknown"),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_read_that_loses_its_connection_is_unknown() {
    let server = MockSshServer::start_with(MockHooks {
        // The metadata and the open answer normally; the first read is lost.
        sftp_request_loss_after: Some(2),
        ..MockHooks::default()
    })
    .await;
    std::fs::write(server.root().join("data.txt"), "hello").unwrap();
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);
    let result = runtime
        .execute(Action::ReadFile {
            path: "data.txt".to_owned(),
            offset: None,
            limit: None,
        })
        .await;

    assert_eq!(result.status, ActionStatus::Unknown, "{result:?}");
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("the SSH connection was lost while trying to read data.txt"),
        "{result:?}"
    );
}

#[tokio::test]
async fn a_byte_read_that_loses_its_connection_is_lost() {
    let server = MockSshServer::start_with(MockHooks {
        sftp_request_loss_after: Some(2),
        ..MockHooks::default()
    })
    .await;
    std::fs::write(server.root().join("data.txt"), "hello").unwrap();
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);

    assert!(
        matches!(
            runtime.read_bytes("data.txt").await,
            Err(ByteError::Lost(_))
        ),
        "a byte read that loses its connection leaves its outcome unknown"
    );
}

#[tokio::test]
async fn a_listing_that_loses_its_connection_is_unknown() {
    let server = MockSshServer::start_with(MockHooks {
        // The directory opens; the first listing reply is lost.
        sftp_request_loss_after: Some(1),
        ..MockHooks::default()
    })
    .await;
    let directory = server.root().join("listing");
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(directory.join("entry.txt"), "").unwrap();
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);
    let result = runtime
        .execute(Action::ListFiles {
            path: "listing".to_owned(),
        })
        .await;

    assert_eq!(result.status, ActionStatus::Unknown, "{result:?}");
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("the SSH connection was lost while trying to list listing"),
        "{result:?}"
    );
}

#[tokio::test]
async fn an_sftp_action_that_drags_past_its_time_limit_is_timed_out() {
    let gate = StallGate::new();
    let server = MockSshServer::start_with(MockHooks {
        // Two requests are answered; every later one is held, so the action
        // has to end at its own deadline rather than per-request timeouts.
        sftp_request_gate_after: Some(2),
        sftp_request_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    std::fs::write(server.root().join("stall.txt"), "hello").unwrap();
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target.clone(),
        generation,
        Duration::from_millis(300),
        test_encoder,
    );
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        runtime.execute(Action::ReadFile {
            path: "stall.txt".to_owned(),
            offset: None,
            limit: None,
        }),
    )
    .await
    .expect("the action's own deadline ends a stalled SFTP action");

    assert_eq!(result.status, ActionStatus::TimedOut, "{result:?}");
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("the file action did not finish within 0.3s"),
        "{result:?}"
    );
    assert!(started.elapsed() < Duration::from_secs(5));
    assert!(
        tokio::time::timeout(Duration::from_secs(5), gate.wait_entered())
            .await
            .is_ok(),
        "the host stalled the action after the earlier requests"
    );
    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "the timed-out SFTP action evicts its connection"
    );
    assert_eq!(fixture.pool.generation(computer), generation);

    // Once the host answers again, the next action dials a fresh connection.
    gate.release();
    let next = tokio::time::timeout(
        Duration::from_secs(5),
        SshRuntime::new(
            Arc::clone(&fixture.pool),
            target,
            generation,
            Duration::from_secs(5),
            test_encoder,
        )
        .execute(Action::ReadFile {
            path: "stall.txt".to_owned(),
            offset: None,
            limit: None,
        }),
    )
    .await
    .expect("the next read completes on a fresh connection");
    assert_eq!(next.status, ActionStatus::Succeeded, "{next:?}");
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn a_write_that_drags_past_its_time_limit_is_unknown() {
    let gate = StallGate::new();
    let server = MockSshServer::start_with(MockHooks {
        // The open and the first write chunk are answered; every later request
        // is held, so the action's deadline ends it after bytes reached the
        // host.
        sftp_request_gate_after: Some(2),
        sftp_request_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    // Warm the pooled connection first, so the action's own deadline covers
    // the write path rather than the dial the test cannot hold.
    drop(fixture.pool.acquire(&target, generation).await.unwrap());
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_secs(1),
        test_encoder,
    );
    // Two write requests: the first chunk lands, the second is held.
    let content = "x".repeat(MAX_SFTP_WRITE + 1024);
    let result = tokio::time::timeout(
        Duration::from_secs(5),
        runtime.execute(Action::WriteFile {
            path: "stall.txt".to_owned(),
            content,
        }),
    )
    .await
    .expect("the action's own deadline ends a stalled write");

    // The bytes of the first chunk may be on the host, so the action never
    // claims a definite timeout.
    assert_eq!(result.status, ActionStatus::Unknown, "{result:?}");
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("whether the bytes arrived is unknown"),
        "{result:?}"
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(10), gate.wait_entered())
            .await
            .is_ok(),
        "the host stalled after the first write chunk"
    );
    assert_eq!(
        std::fs::read(server.root().join("stall.txt"))
            .unwrap()
            .len(),
        MAX_SFTP_WRITE,
        "the first write request landed on the host before the deadline"
    );
    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "the timed-out write evicts its connection"
    );
}

#[tokio::test]
async fn a_transfer_write_that_drags_past_its_time_limit_is_lost() {
    let gate = StallGate::new();
    let server = MockSshServer::start_with(MockHooks {
        sftp_request_gate_after: Some(2),
        sftp_request_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    // Warm the pooled connection first: the action's deadline is about the
    // write requests, not the dial.
    drop(fixture.pool.acquire(&target, generation).await.unwrap());
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_secs(1),
        test_encoder,
    );
    let bytes = "x".repeat(MAX_SFTP_WRITE + 1024);
    let error = tokio::time::timeout(
        Duration::from_secs(5),
        runtime.write_bytes("stall.txt", bytes.into_bytes()),
    )
    .await
    .expect("the action's own deadline ends a stalled transfer write")
    .unwrap_err();

    assert!(matches!(error, ByteError::Lost(_)), "{error:?}");
    assert!(
        error
            .to_string()
            .contains("whether the bytes arrived is unknown"),
        "{error}"
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(10), gate.wait_entered())
            .await
            .is_ok(),
        "the host stalled after the first write request"
    );
    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "the timed-out transfer write evicts its connection"
    );
}

#[tokio::test]
async fn a_stalled_byte_read_is_timed_out() {
    let gate = StallGate::new();
    let server = MockSshServer::start_with(MockHooks {
        sftp_request_gate_after: Some(2),
        sftp_request_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    std::fs::write(server.root().join("stall.txt"), "hello").unwrap();
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_millis(300),
        test_encoder,
    );
    let error = tokio::time::timeout(Duration::from_secs(5), runtime.read_bytes("stall.txt"))
        .await
        .expect("the action's own deadline ends a stalled byte read")
        .unwrap_err();

    assert!(matches!(error, ByteError::TimedOut(_)), "{error:?}");
    assert!(
        error
            .to_string()
            .contains("the file action did not finish within 0.3s"),
        "{error}"
    );
    assert!(
        tokio::time::timeout(Duration::from_secs(5), gate.wait_entered())
            .await
            .is_ok(),
        "the host stalled the action after the earlier requests"
    );
    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "the timed-out byte read evicts its connection"
    );
}

#[tokio::test]
async fn an_inner_sftp_timeout_on_a_read_evicts_the_connection_and_reconnects() {
    let gate = StallGate::new();
    let server = MockSshServer::start_with(MockHooks {
        sftp_request_gate_after: Some(0),
        sftp_request_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    std::fs::write(server.root().join("note.txt"), "hello").unwrap();
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    // The library's per-request timeout fires at 1s; the action's own limit is
    // longer, so the action answers a timeout instead of the outer deadline.
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target.clone(),
        generation,
        Duration::from_secs(5),
        test_encoder,
    )
    .with_sftp_request_timeout(1);
    let started = std::time::Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(4),
        runtime.execute(Action::ReadFile {
            path: "note.txt".to_owned(),
            offset: None,
            limit: None,
        }),
    )
    .await
    .expect("the inner SFTP request timeout ends the action before its own limit");

    assert_eq!(result.status, ActionStatus::TimedOut, "{result:?}");
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("cannot read note.txt: the request timed out"),
        "{result:?}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "the inner request timeout ended the action"
    );
    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "the inner SFTP timeout evicts the dead connection"
    );
    assert_eq!(server.connections(), 1);

    gate.release();
    let next = tokio::time::timeout(
        Duration::from_secs(5),
        fixture.runtime(target).execute(Action::ReadFile {
            path: "note.txt".to_owned(),
            offset: None,
            limit: None,
        }),
    )
    .await
    .expect("the next read reconnects");
    assert_eq!(next.status, ActionStatus::Succeeded, "{next:?}");
    assert_eq!(
        next.output.text,
        "1: hello\n\n(End of file - total 1 lines)"
    );
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn an_inner_sftp_timeout_on_a_transfer_write_evicts_the_connection() {
    let gate = StallGate::new();
    let server = MockSshServer::start_with(MockHooks {
        sftp_request_gate_after: Some(0),
        sftp_request_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_secs(5),
        test_encoder,
    )
    .with_sftp_request_timeout(1);
    let error = tokio::time::timeout(
        Duration::from_secs(4),
        runtime.write_bytes("stalled.bin", b"bytes".to_vec()),
    )
    .await
    .expect("the inner SFTP request timeout ends the write before its own limit")
    .unwrap_err();

    assert!(matches!(error, ByteError::Lost(_)), "{error:?}");
    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "the inner SFTP timeout evicts the dead connection"
    );

    gate.release();
    tokio::time::timeout(
        Duration::from_secs(5),
        runtime.write_bytes("stalled.bin", b"bytes".to_vec()),
    )
    .await
    .expect("the next write reconnects")
    .unwrap();
    assert_eq!(
        std::fs::read(server.root().join("stalled.bin")).unwrap(),
        b"bytes"
    );
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn an_inner_sftp_timeout_on_a_listing_evicts_the_connection() {
    let gate = StallGate::new();
    let server = MockSshServer::start_with(MockHooks {
        sftp_request_gate_after: Some(0),
        sftp_request_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    std::fs::write(server.root().join("entry.txt"), "").unwrap();
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target.clone(),
        generation,
        Duration::from_secs(5),
        test_encoder,
    )
    .with_sftp_request_timeout(1);
    let result = tokio::time::timeout(
        Duration::from_secs(4),
        runtime.execute(Action::ListFiles {
            path: ".".to_owned(),
        }),
    )
    .await
    .expect("the inner SFTP request timeout ends the listing before its own limit");

    assert_eq!(result.status, ActionStatus::TimedOut, "{result:?}");
    assert!(
        result
            .error
            .as_deref()
            .unwrap_or_default()
            .contains("cannot list .: the request timed out"),
        "{result:?}"
    );
    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "the inner SFTP timeout evicts the dead connection"
    );

    gate.release();
    let next = tokio::time::timeout(
        Duration::from_secs(5),
        fixture.runtime(target).execute(Action::ListFiles {
            path: ".".to_owned(),
        }),
    )
    .await
    .expect("the next listing reconnects");
    assert_eq!(next.status, ActionStatus::Succeeded, "{next:?}");
    assert!(next.output.text.contains("file entry.txt"));
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn mid_transfer_sftp_write_timeout_evicts_without_waiting_for_remote_close() {
    let gate = StallGate::new();
    // Request 1 (`open`) succeeds; request 2 (`write`) stalls. Waiting on
    // `session.close` would burn a second 1s timeout and trip the 1.8s outer
    // deadline instead of reporting the inner write timeout.
    let server = MockSshServer::start_with(MockHooks {
        sftp_request_gate_after: Some(1),
        sftp_request_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_millis(1800),
        test_encoder,
    )
    .with_sftp_request_timeout(1);
    let error = runtime
        .write_bytes("mid-write.bin", b"bytes".to_vec())
        .await
        .unwrap_err();
    assert!(
        matches!(&error, ByteError::Lost(message) if message.contains("the host did not answer while trying to write mid-write.bin")),
        "mid-write timeout must return after one SFTP timeout without awaiting close: {error:?}"
    );
    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "mid-write timeout evicts the connection"
    );

    gate.release();
    runtime
        .write_bytes("mid-write.bin", b"bytes".to_vec())
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(server.root().join("mid-write.bin")).unwrap(),
        b"bytes"
    );
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn mid_transfer_sftp_read_bytes_timeout_evicts_without_waiting_for_remote_close() {
    let gate = StallGate::new();
    // Requests 1 (`stat`) and 2 (`open`) succeed; request 3 (`read`) stalls.
    let server = MockSshServer::start_with(MockHooks {
        sftp_request_gate_after: Some(2),
        sftp_request_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    std::fs::write(server.root().join("mid-read.bin"), b"payload").unwrap();
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_millis(1800),
        test_encoder,
    )
    .with_sftp_request_timeout(1);
    let error = runtime.read_bytes("mid-read.bin").await.unwrap_err();
    assert!(
        matches!(&error, ByteError::TimedOut(message) if message.contains("mid-read.bin did not answer in time")),
        "mid-read timeout must return after one SFTP timeout without awaiting close: {error:?}"
    );
    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "mid-read timeout evicts the connection"
    );

    gate.release();
    assert_eq!(
        runtime.read_bytes("mid-read.bin").await.unwrap(),
        b"payload"
    );
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn sftp_create_parents_timeout_evicts_on_first_stalled_segment() {
    let gate = StallGate::new();
    // Request 1 (`stat("a")`) stalls; ignoring it would burn one timeout per
    // parent `stat`/`mkdir` before `open`.
    let server = MockSshServer::start_with(MockHooks {
        sftp_request_gate_after: Some(0),
        sftp_request_gate: Some(Arc::clone(&gate)),
        ..MockHooks::default()
    })
    .await;
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let computer = target.computer;
    let generation = fixture.pool.generation(computer);
    let runtime = SshRuntime::new(
        Arc::clone(&fixture.pool),
        target,
        generation,
        Duration::from_millis(1800),
        test_encoder,
    )
    .with_sftp_request_timeout(1);
    let error = runtime
        .write_bytes("a/b/c/nested.bin", b"nested".to_vec())
        .await
        .unwrap_err();
    assert!(
        matches!(&error, ByteError::Lost(message) if message.contains("the host did not answer while trying to write a/b/c/nested.bin")),
        "create_parents must abort on the first timeout instead of swallowing it: {error:?}"
    );
    assert!(
        !fixture.pool.has_cached_connection_for_test(computer),
        "create_parents timeout evicts the connection"
    );

    gate.release();
    runtime
        .write_bytes("a/b/c/nested.bin", b"nested".to_vec())
        .await
        .unwrap();
    assert_eq!(
        std::fs::read(server.root().join("a/b/c/nested.bin")).unwrap(),
        b"nested"
    );
    assert_eq!(server.connections(), 2);
}

#[tokio::test]
async fn an_action_hides_the_endpoint_while_the_owner_status_keeps_the_reason() {
    let fixture = Fixture::new(true).await;

    // A refused credential: the action says only that the sign-in failed,
    // while the owner-facing status keeps the account it was tried for.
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
    let result = fixture
        .runtime(target)
        .execute(Action::Shell {
            command: "printf no".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed);
    let error = result.error.unwrap_or_default();
    assert_eq!(error, "the SSH Computer refused the sign-in");
    assert!(!error.contains("tester"), "{error}");
    assert!(!error.contains("127.0.0.1"), "{error}");
    assert!(!error.contains(&server.port().to_string()), "{error}");
    match fixture.pool.status(computer) {
        SshStatus::Unreachable(reason) => {
            assert!(
                reason.contains("authentication failed for user tester"),
                "{reason}"
            );
        }
        other => panic!("unexpected status {other:?}"),
    }

    // A host key that does not match: the action carries no fingerprint, the
    // owner's status carries both.
    let other = MockSshServer::start().await;
    let mut target = fixture.target(&other, false, "").await;
    target.config.host_key_fingerprint = WRONG_FINGERPRINT.to_owned();
    let computer = target.computer;
    let result = fixture
        .runtime(target)
        .execute(Action::Shell {
            command: "printf no".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed);
    let error = result.error.unwrap_or_default();
    assert_eq!(
        error,
        "the SSH Computer's host key does not match its saved fingerprint"
    );
    assert!(!error.contains(WRONG_FINGERPRINT), "{error}");
    assert!(!error.contains(other.fingerprint()), "{error}");
    match fixture.pool.status(computer) {
        SshStatus::Unreachable(reason) => {
            assert!(reason.contains(WRONG_FINGERPRINT), "{reason}");
            assert!(reason.contains(other.fingerprint()), "{reason}");
        }
        status => panic!("unexpected status {status:?}"),
    }

    // An address that never answers: the action names no host or port, the
    // owner's status names both.
    let reserved = tokio::net::TcpSocket::new_v4().unwrap();
    reserved
        .bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap();
    let port = reserved.local_addr().unwrap().port();
    let mut target = fixture.target(&server, false, "").await;
    target.config.port = port;
    let computer = target.computer;
    let result = fixture
        .runtime(target)
        .execute(Action::Shell {
            command: "printf no".to_owned(),
        })
        .await;
    assert_eq!(result.status, ActionStatus::Failed);
    assert_eq!(
        result.error.as_deref(),
        Some("cannot reach the SSH Computer's host")
    );
    match fixture.pool.status(computer) {
        SshStatus::Unreachable(reason) => {
            assert!(reason.contains("127.0.0.1"), "{reason}");
            assert!(reason.contains("cannot reach 127.0.0.1"), "{reason}");
        }
        status => panic!("unexpected status {status:?}"),
    }
    drop(reserved);
}

#[tokio::test]
async fn edit_file_uses_posix_rename_preserves_mode_and_falls_back_cleanly() {
    // 1. Default mock supports `posix-rename@openssh.com` and rejects plain
    //    SFTP v3 `rename` over an existing target.
    let server = MockSshServer::start().await;
    let file_path = server.root().join("script.sh");
    std::fs::write(&file_path, "alpha=1\nbeta=2\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&file_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let fixture = Fixture::new(true).await;
    let target = fixture.target(&server, false, "").await;
    let runtime = fixture.runtime(target);
    let edited = runtime
        .execute(Action::EditFile {
            path: "script.sh".to_owned(),
            old_string: "beta=2".to_owned(),
            new_string: "beta=9".to_owned(),
            replace_all: false,
        })
        .await;
    assert_eq!(edited.status, ActionStatus::Succeeded, "{edited:?}");
    assert_eq!(
        std::fs::read_to_string(&file_path).unwrap(),
        "alpha=1\nbeta=9\n"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        assert_eq!(
            std::fs::metadata(&file_path).unwrap().permissions().mode() & 0o777,
            0o755
        );
    }
    let leftovers: Vec<_> = std::fs::read_dir(server.root())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with(".neha-edit-"))
        .collect();
    assert!(
        leftovers.is_empty(),
        "no temp files left behind: {leftovers:?}"
    );

    // 2. When `posix-rename@openssh.com` returns `OpUnsupported`, edit_file
    //    cleans up the temp file and falls back to in-place overwrite.
    let no_posix = MockSshServer::start_with(MockHooks {
        disable_posix_rename: true,
        ..MockHooks::default()
    })
    .await;
    let p2 = no_posix.root().join("fallback.txt");
    std::fs::write(&p2, "old-value").unwrap();
    let target2 = fixture.target(&no_posix, false, "").await;
    let res2 = fixture
        .runtime(target2)
        .execute(Action::EditFile {
            path: "fallback.txt".to_owned(),
            old_string: "old-value".to_owned(),
            new_string: "new-value".to_owned(),
            replace_all: false,
        })
        .await;
    assert_eq!(res2.status, ActionStatus::Succeeded, "{res2:?}");
    assert_eq!(std::fs::read_to_string(&p2).unwrap(), "new-value");
    let leftovers2: Vec<_> = std::fs::read_dir(no_posix.root())
        .unwrap()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_name().to_string_lossy().starts_with(".neha-edit-"))
        .collect();
    assert!(
        leftovers2.is_empty(),
        "temp file removed on OpUnsupported fallback"
    );

    // 3. When temp creation is denied (`PermissionDenied`), falls back cleanly.
    let deny_tmp = MockSshServer::start_with(MockHooks {
        deny_sftp_temp_create: true,
        ..MockHooks::default()
    })
    .await;
    let p3 = deny_tmp.root().join("readonly-dir.txt");
    std::fs::write(&p3, "before").unwrap();
    let target3 = fixture.target(&deny_tmp, false, "").await;
    let res3 = fixture
        .runtime(target3)
        .execute(Action::EditFile {
            path: "readonly-dir.txt".to_owned(),
            old_string: "before".to_owned(),
            new_string: "after".to_owned(),
            replace_all: false,
        })
        .await;
    assert_eq!(res3.status, ActionStatus::Succeeded, "{res3:?}");
    assert_eq!(std::fs::read_to_string(&p3).unwrap(), "after");

    // 4. Editing a remote symlink preserves the symlink itself and atomically
    //    updates the real target file (both when realpath succeeds and when
    //    realpath fails and falls back to in-place overwrite).
    #[cfg(unix)]
    {
        let target_dir = server.root().join("targets");
        std::fs::create_dir(&target_dir).unwrap();
        let real_target = target_dir.join("real.txt");
        let link_path = server.root().join("link.txt");
        std::fs::write(&real_target, "target-v1\n").unwrap();
        std::os::unix::fs::symlink(&real_target, &link_path).unwrap();

        let edited_link = runtime
            .execute(Action::EditFile {
                path: "link.txt".to_owned(),
                old_string: "target-v1".to_owned(),
                new_string: "target-v2".to_owned(),
                replace_all: false,
            })
            .await;
        assert_eq!(
            edited_link.status,
            ActionStatus::Succeeded,
            "{edited_link:?}"
        );
        assert!(
            std::fs::symlink_metadata(&link_path)
                .unwrap()
                .file_type()
                .is_symlink(),
            "remote symlink must stay a symlink after edit_file"
        );
        assert_eq!(
            std::fs::read_to_string(&real_target).unwrap(),
            "target-v2\n"
        );
        assert_eq!(std::fs::read_to_string(&link_path).unwrap(), "target-v2\n");

        // When `realpath` is refused, editing a remote symlink falls back to
        // in-place overwrite and still preserves the symlink.
        let no_realpath = MockSshServer::start_with(MockHooks {
            fail_sftp_realpath: true,
            ..MockHooks::default()
        })
        .await;
        let real2 = no_realpath.root().join("real2.txt");
        let link2 = no_realpath.root().join("link2.txt");
        std::fs::write(&real2, "fb-v1\n").unwrap();
        std::os::unix::fs::symlink(&real2, &link2).unwrap();
        let target_nr = fixture.target(&no_realpath, false, "").await;
        let res_nr = fixture
            .runtime(target_nr)
            .execute(Action::EditFile {
                path: "link2.txt".to_owned(),
                old_string: "fb-v1".to_owned(),
                new_string: "fb-v2".to_owned(),
                replace_all: false,
            })
            .await;
        assert_eq!(res_nr.status, ActionStatus::Succeeded, "{res_nr:?}");
        assert!(
            std::fs::symlink_metadata(&link2)
                .unwrap()
                .file_type()
                .is_symlink(),
            "remote symlink must stay a symlink on realpath fallback"
        );
        assert_eq!(std::fs::read_to_string(&real2).unwrap(), "fb-v2\n");
    }
}

#[tokio::test]
async fn edit_file_rejects_toctou_modification_and_deletion_over_sftp() {
    for delete_instead in [false, true] {
        let gate = StallGate::new();
        // Hold exclusive temp-file creation after the read session and initial
        // stat have finished, then mutate or delete the target before the
        // pre-rename fingerprint check runs.
        let server = MockSshServer::start_with(MockHooks {
            sftp_temp_create_gate: Some(Arc::clone(&gate)),
            ..MockHooks::default()
        })
        .await;
        let path = server.root().join("race.txt");
        std::fs::write(&path, "hello world").unwrap();
        let fixture = Fixture::new(true).await;
        let target = fixture.target(&server, false, "").await;
        let runtime = fixture.runtime(target);
        let edit_fut = runtime.execute(Action::EditFile {
            path: "race.txt".to_owned(),
            old_string: "world".to_owned(),
            new_string: "neha".to_owned(),
            replace_all: false,
        });
        tokio::pin!(edit_fut);
        tokio::select! {
            _ = &mut edit_fut => panic!("edit_file should pause at the temp-create gate"),
            _ = gate.wait_entered() => {}
        }
        if delete_instead {
            std::fs::remove_file(&path).unwrap();
        } else {
            std::fs::write(&path, "hello concurrent change!").unwrap();
        }
        gate.release();

        let result = edit_fut.await;
        assert_eq!(result.status, ActionStatus::Failed, "{result:?}");
        assert!(
            result
                .output
                .text
                .contains("the file changed while editing; read it again and retry"),
            "{result:?}"
        );
        if delete_instead {
            assert!(!path.exists(), "deleted remote file must not be recreated");
        } else {
            assert_eq!(
                std::fs::read_to_string(&path).unwrap(),
                "hello concurrent change!"
            );
        }
        let leftovers: Vec<_> = std::fs::read_dir(server.root())
            .unwrap()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_name().to_string_lossy().starts_with(".neha-edit-"))
            .collect();
        assert!(leftovers.is_empty(), "no temp files leaked: {leftovers:?}");
    }
}

#[tokio::test]
async fn an_owners_probe_and_status_keep_the_endpoint_detail() {
    let fixture = Fixture::new(true).await;
    let server = MockSshServer::start().await;
    let computer = Id::new();
    let secret = password_input(&server).await;
    let result = fixture
        .pool
        .probe(
            Some(computer),
            None,
            SshProbeInput {
                host: "127.0.0.1",
                port: server.port(),
                username: "tester",
                auth: Some(&secret),
                host_key_fingerprint: Some(WRONG_FINGERPRINT),
            },
        )
        .await
        .unwrap();
    let error = result.error.expect("the mismatch is explained");
    assert!(error.contains(WRONG_FINGERPRINT), "{error}");
    assert!(error.contains(server.fingerprint()), "{error}");
    match fixture.pool.status(computer) {
        SshStatus::Unreachable(reason) => {
            assert!(reason.contains(WRONG_FINGERPRINT), "{reason}");
            assert!(reason.contains(server.fingerprint()), "{reason}");
        }
        status => panic!("unexpected status {status:?}"),
    }

    // An unreachable host keeps its address in the owner's result and status.
    let reserved = tokio::net::TcpSocket::new_v4().unwrap();
    reserved
        .bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap();
    let port = reserved.local_addr().unwrap().port();
    let computer = Id::new();
    let result = fixture
        .pool
        .probe(
            Some(computer),
            None,
            SshProbeInput {
                host: "127.0.0.1",
                port,
                username: "tester",
                auth: None,
                host_key_fingerprint: Some(server.fingerprint()),
            },
        )
        .await
        .unwrap();
    let error = result.error.expect("the unreachable host is explained");
    assert!(error.contains("127.0.0.1"), "{error}");
    assert!(error.contains("cannot reach 127.0.0.1"), "{error}");
    match fixture.pool.status(computer) {
        SshStatus::Unreachable(reason) => {
            assert!(reason.contains("127.0.0.1"), "{reason}");
            assert!(reason.contains("cannot reach 127.0.0.1"), "{reason}");
        }
        status => panic!("unexpected status {status:?}"),
    }
    drop(reserved);
}
