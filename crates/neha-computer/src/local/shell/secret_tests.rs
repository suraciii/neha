//! The private files one action's multi-line credentials are delivered in.

use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};

use super::SecretFiles;

#[test]
fn secret_files_are_private_and_removed_with_their_guard() {
    let files = SecretFiles::host(&[("KEY_FILE".to_owned(), "private\nkey".to_owned())]).unwrap();
    assert_eq!(files.env.len(), 1);
    assert_eq!(files.env[0].0, "KEY_FILE");
    let path = PathBuf::from(&files.env[0].1);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "private\nkey");
    assert_eq!(
        std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
        0o600,
        "the credential file is readable by its owner alone"
    );
    let directory = path.parent().expect("the private directory").to_path_buf();
    assert_eq!(
        std::fs::metadata(&directory).unwrap().permissions().mode() & 0o777,
        0o700,
        "only its owner enters the directory"
    );

    drop(files);
    assert!(!path.exists(), "the action's file is removed with it");
    assert!(!directory.exists(), "the private directory is removed too");
}

/// Runs one managed shell action, which needs no platform fence.
#[cfg(target_os = "linux")]
async fn action(runtime: &super::LocalRuntime, command: &str) -> crate::action::ActionResult {
    use crate::action::ComputerRuntime as _;

    runtime
        .execute(crate::action::Action::Shell {
            command: command.to_owned(),
        })
        .await
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_action_reads_its_secret_file_then_the_run_removes_it() {
    let workspace = tempfile::tempdir().unwrap();
    let runtime = super::LocalRuntime::new(workspace.path()).unwrap();
    runtime.set_secret_files(vec![(
        "NEHA_TEST_SECRET_FILE".to_owned(),
        "line one\nline two".to_owned(),
    )]);
    let result = action(
        &runtime,
        "stat -c '%a' \"$NEHA_TEST_SECRET_FILE\"; \
         cat \"$NEHA_TEST_SECRET_FILE\"; \
         printf '\\n%s' \"$NEHA_TEST_SECRET_FILE\"",
    )
    .await;
    assert_eq!(
        result.status,
        crate::action::ActionStatus::Succeeded,
        "{}",
        result.output.text
    );
    let stdout = result
        .output
        .text
        .split_once("stdout:\n")
        .expect("the shell printed its stdout")
        .1;
    let mut lines = stdout.lines();
    assert_eq!(lines.next(), Some("600"));
    assert_eq!(lines.next(), Some("line one"));
    assert_eq!(lines.next(), Some("line two"));
    let path = lines.next().expect("the path the variable named");
    assert!(
        path.contains("neha-secrets-"),
        "the file sits in the action's private directory: {path}"
    );
    assert!(!Path::new(path).exists(), "the finished action removed it");

    // The next action sees the replaced list: an entry the User removed no
    // longer arrives.
    runtime.set_secret_files(Vec::new());
    let result = action(&runtime, "printf '%s' \"${NEHA_TEST_SECRET_FILE-}\"").await;
    assert_eq!(result.status, crate::action::ActionStatus::Succeeded);
    assert_eq!(result.output.text, "exit code: 0\n");
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_hosted_action_reads_its_secret_file_from_the_sandbox() {
    if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
        eprintln!("skipping the hosted secret test: NEHA_TEST_BWRAP is not set");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let runtime = super::LocalRuntime::hosted(directory.path().join("workspace"))
        .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a Hosted sandbox");
    runtime.set_secret_files(vec![(
        "NEHA_TEST_SECRET_FILE".to_owned(),
        "hosted secret".to_owned(),
    )]);
    let result = action(
        &runtime,
        "cat \"$NEHA_TEST_SECRET_FILE\"; printf '\\n%s' \"$NEHA_TEST_SECRET_FILE\"",
    )
    .await;
    assert_eq!(
        result.status,
        crate::action::ActionStatus::Succeeded,
        "{}",
        result.output.text
    );
    assert!(
        result
            .output
            .text
            .contains("hosted secret\n/tmp/neha-secrets/secret-0"),
        "{}",
        result.output.text
    );
}

/// Whether a host temporary directory the old shape would have created
/// holds `token` in one of its files.
///
/// The old shape wrote a sandboxed action's secrets under a host
/// `/tmp/neha-secrets-*` directory until the action ended. The anonymous
/// file must never appear there, not even while the guard is alive.
#[cfg(target_os = "linux")]
fn host_temp_directory_holds(token: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(std::env::temp_dir()) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let path = entry.path();
        let is_secret_directory = path.is_dir()
            && path
                .file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| name.starts_with("neha-secrets-"));
        is_secret_directory
            && std::fs::read_dir(&path).is_ok_and(|files| {
                files.flatten().any(|file| {
                    std::fs::read_to_string(file.path())
                        .is_ok_and(|contents| contents.contains(token))
                })
            })
    })
}

/// An action's secret bytes, at the time its guard is alive.
#[cfg(target_os = "linux")]
const HOST_DIRECTORY_TOKEN: &str = "neha-secret-regression-token";

#[cfg(target_os = "linux")]
#[test]
#[allow(unsafe_code)]
fn a_sandboxed_secret_is_an_anonymous_sealed_file() {
    use std::io::{Read as _, Write as _};
    use std::os::fd::AsRawFd as _;

    let entries = [(
        "KEY_FILE".to_owned(),
        format!("line one\n{HOST_DIRECTORY_TOKEN}"),
    )];
    let mut arguments = ["--"]
        .into_iter()
        .map(std::ffi::OsString::from)
        .collect::<Vec<_>>();
    let (files, fds) = super::bubblewrap_secret_files(&entries, &mut arguments).unwrap();

    assert_eq!(
        files.env,
        [(
            "KEY_FILE".to_owned(),
            "/tmp/neha-secrets/secret-0".to_owned()
        )]
    );
    assert_eq!(fds.len(), 1, "one descriptor per secret");
    assert!(
        fds[0] != super::SCRIPT_FD,
        "the child overwrites the script number before it reads a secret"
    );
    assert!(
        !host_temp_directory_holds(HOST_DIRECTORY_TOKEN),
        "the secret must never be written to the host's temporary directory"
    );

    let secret = &files.sealed[0];
    let metadata = secret.metadata().unwrap();
    assert_eq!(
        metadata.permissions().mode() & 0o777,
        0o600,
        "only the sandbox user reads the secret"
    );
    let expected_seals = libc::F_SEAL_WRITE | libc::F_SEAL_SHRINK | libc::F_SEAL_GROW;
    // SAFETY: `secret` is a live memfd created with MFD_ALLOW_SEALING.
    let seals = unsafe { libc::fcntl(secret.as_raw_fd(), libc::F_GET_SEALS) };
    assert_eq!(
        seals & expected_seals,
        expected_seals,
        "the delivered bytes cannot change"
    );
    let mut content = String::new();
    let mut reader = secret;
    reader.read_to_string(&mut content).unwrap();
    assert_eq!(content, "line one\nneha-secret-regression-token");
    assert!(
        secret.try_clone().unwrap().write_all(b"x").is_err(),
        "a sealed secret refuses writes"
    );

    drop(files);
    assert!(
        !host_temp_directory_holds(HOST_DIRECTORY_TOKEN),
        "the guard leaves no host directory behind"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn a_private_file_moves_off_a_reserved_descriptor() {
    use std::io::Read as _;
    use std::os::fd::AsRawFd as _;

    let file = super::sealed_secret(b"line one").unwrap();
    let original = file.as_raw_fd();
    let moved = super::off_reserved_fds(file, &[original]).unwrap();
    assert_ne!(moved.as_raw_fd(), original, "the reserved number is freed");
    assert!(
        moved.as_raw_fd() > super::SCRIPT_FD,
        "the copy is above the one-digit range"
    );
    let mut content = String::new();
    let mut reader = &moved;
    reader.read_to_string(&mut content).unwrap();
    assert_eq!(
        content, "line one",
        "the bytes and the seal survive the move"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_hosted_action_keeps_no_secret_descriptor() {
    if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
        eprintln!("skipping the hosted descriptor test: NEHA_TEST_BWRAP is not set");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let runtime = super::LocalRuntime::hosted(directory.path().join("workspace"))
        .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a Hosted sandbox");
    let token = "neha-hosted-secret-token";
    runtime.set_secret_files(vec![(
        "NEHA_TEST_SECRET_FILE".to_owned(),
        format!("line one\n{token}"),
    )]);
    let command = format!("sleep 1\n{DESCRIPTOR_AUDIT}\ncat \"$NEHA_TEST_SECRET_FILE\"");
    let (result, seen_on_host) = run_watching_host_temp(&runtime, &command, token).await;
    assert_eq!(
        result.status,
        crate::action::ActionStatus::Succeeded,
        "{}",
        result.output.text
    );
    assert!(
        !result.output.text.contains("OPEN "),
        "a host directory descriptor stayed in the sandbox: {}",
        result.output.text
    );
    assert!(
        !result.output.text.contains("ESCAPED"),
        "a leftover descriptor wrote a host file: {}",
        result.output.text
    );
    assert!(
        result.output.text.contains(token),
        "the action still reads its secret: {}",
        result.output.text
    );
    assert!(
        !seen_on_host,
        "the secret reached a host directory while the action ran"
    );
    assert!(
        !host_temp_directory_holds(token),
        "the secret never reaches a host directory"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_hosted_skill_script_reads_its_secret_file() {
    if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
        eprintln!("skipping the hosted script test: NEHA_TEST_BWRAP is not set");
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let runtime = super::LocalRuntime::hosted(directory.path().join("workspace"))
        .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a Hosted sandbox");
    runtime.set_secret_files(vec![(
        "NEHA_TEST_SECRET_FILE".to_owned(),
        "line one\nline two".to_owned(),
    )]);
    // A sealed skill script and a sealed secret both inherit descriptors
    // through the same child hook; one must not overwrite the other.
    let result = runtime
        .run_script(
            "read-secret.sh",
            "#!/bin/sh\ncat \"$NEHA_TEST_SECRET_FILE\"",
            &[],
        )
        .await;
    assert_eq!(
        result.status,
        crate::action::ActionStatus::Succeeded,
        "{}",
        result.output.text
    );
    assert!(
        result.output.text.contains("line one\nline two"),
        "{}",
        result.output.text
    );
}

/// Spawns one shell whose parent plants inheritable sentinels on a
/// one-digit and a two-digit descriptor, then runs `mark` in the child.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn spawn_with_inherited_sentinels(mark: fn() -> std::io::Result<()>) -> std::process::Output {
    use std::os::fd::AsRawFd as _;
    use std::os::unix::process::CommandExt as _;

    let sentinel = super::private_memfd(c"neha-inherited-sentinel", b"", 0o600).unwrap();
    let source = sentinel.as_raw_fd();
    let mut command = std::process::Command::new("/bin/sh");
    command
        .arg("-c")
        .arg(
            "for fd in /proc/self/fd/*; do \
             printf '%s -> %s\\n' \"$fd\" \"$(readlink \"$fd\" 2>/dev/null)\"; \
             done",
        )
        .stdin(std::process::Stdio::null());
    // SAFETY: the closure runs in the child between `fork` and `exec`,
    // where only async-signal-safe calls are allowed; `dup2` and `fcntl`
    // only change this child's own descriptor table and allocate nothing.
    // The sentinel stays open in the parent until the child exists.
    unsafe {
        command.pre_exec(move || {
            // The daemon would inherit these as plain open files; the hook
            // must mark them close-on-exec before the exec closes them.
            for target in [super::SCRIPT_FD, 10] {
                if source != target && libc::dup2(source, target) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::fcntl(target, libc::F_SETFD, 0) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
            }
            mark()
        });
    }
    command.output().unwrap()
}

#[cfg(target_os = "linux")]
#[test]
fn the_sandbox_hook_closes_every_inherited_descriptor() {
    // Control: without the hook the planted sentinels really are visible
    // to the command, so the assertion below cannot pass vacuously.
    let unhidden = spawn_with_inherited_sentinels(|| Ok(()));
    assert!(
        unhidden.status.success(),
        "the control child failed: {}",
        String::from_utf8_lossy(&unhidden.stderr)
    );
    let unhidden_listing = String::from_utf8_lossy(&unhidden.stdout);
    assert!(
        unhidden_listing.contains("neha-inherited-sentinel"),
        "the sentinel setup does not leak without the hook: {unhidden_listing}"
    );

    let output = spawn_with_inherited_sentinels(super::mark_inherited_fds_close_on_exec);
    assert!(
        output.status.success(),
        "the child failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let listing = String::from_utf8_lossy(&output.stdout);
    assert!(
        !listing.contains("neha-inherited-sentinel"),
        "an inherited descriptor reached the command: {listing}"
    );
    assert!(
        listing.contains("/proc/self/fd/0"),
        "the command kept its standard descriptors: {listing}"
    );
}

#[cfg(target_os = "linux")]
#[test]
#[allow(unsafe_code)]
fn a_failed_descriptor_mark_refuses_the_spawn() {
    use std::os::unix::process::CommandExt as _;

    let mut command = std::process::Command::new("/bin/sh");
    command.arg("-c").arg("exit 0");
    // The kernel's `close_range` cannot be made to fail safely, so the test
    // drives the same mark through a system-call number the kernel does not
    // know: the spawn must be refused instead of exec'ing with inherited
    // descriptors.
    // SAFETY: the closure runs between `fork` and `exec` and only makes a
    // failing system call; it allocates nothing.
    let error = unsafe {
        command.pre_exec(|| super::close_range_cloexec(-1));
        command.output()
    }
    .expect_err("a failed descriptor mark must refuse the spawn");
    assert_eq!(
        error.raw_os_error(),
        Some(libc::ENOSYS),
        "the spawn failure keeps the kernel's reason: {error}"
    );
    let message = super::spawn_failure_message(&error);
    assert!(
        message.contains("close_range") && message.contains("CLOSE_RANGE_CLOEXEC"),
        "the failure names the missing capability: {message}"
    );
}

/// The test that runs in a dedicated process with inherited sentinels.
#[cfg(target_os = "linux")]
const INHERITED_SENTINEL_CHILD: &str = "local::shell::secret_tests::an_inherited_daemon_descriptor_never_reaches_a_sandboxed_command_child";

/// The environment marker that switches the sentinel child test on.
#[cfg(target_os = "linux")]
const INHERITED_SENTINEL_MARKER: &str = "NEHA_INHERITED_FD_CHILD";

/// Lists every descriptor the command inherited.
#[cfg(target_os = "linux")]
const LIST_DESCRIPTORS: &str = r#"
for fd in /proc/self/fd/*; do
    printf '%s -> %s\n' "$fd" "$(readlink "$fd" 2>/dev/null)"
done
printf 'AUDIT-DONE\n'
"#;

/// Plants one inheritable anonymous file at `descriptor`.
///
/// The dedicated child process owns this descriptor table, so it can place
/// a sentinel on the one-digit and two-digit numbers a real daemon could
/// happen to use. The finding is that a spawn must close it at exec, not
/// which number it chose.
#[cfg(target_os = "linux")]
#[allow(unsafe_code)]
fn plant_inherited_sentinel(descriptor: libc::c_int) -> libc::c_int {
    use std::os::fd::AsRawFd as _;

    let sentinel = super::private_memfd(c"neha-inherited-sentinel", b"", 0o600).unwrap();
    let source = sentinel.as_raw_fd();
    // SAFETY: `descriptor` belongs to this dedicated test process's own
    // descriptor table.
    assert!(
        unsafe { libc::dup2(source, descriptor) } >= 0,
        "cannot plant the inherited sentinel"
    );
    // The daemon's descriptor would not be close-on-exec: the sandbox hook
    // is what keeps it from being inherited.
    assert_eq!(
        unsafe { libc::fcntl(descriptor, libc::F_SETFD, 0) },
        0,
        "cannot make the inherited sentinel inheritable"
    );
    if source == descriptor {
        std::mem::forget(sentinel);
    }
    descriptor
}

#[cfg(target_os = "linux")]
#[test]
#[allow(unsafe_code)]
fn an_inherited_daemon_descriptor_never_reaches_a_sandboxed_command_child() {
    if std::env::var_os(INHERITED_SENTINEL_MARKER).is_none() {
        eprintln!("skipping the inherited-descriptor child; its parent starts it");
        return;
    }
    let low = plant_inherited_sentinel(super::SCRIPT_FD);
    let high = plant_inherited_sentinel(10);
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    runtime.block_on(async {
        let directory = tempfile::tempdir().unwrap();
        let hosted = super::LocalRuntime::hosted(directory.path().join("workspace"))
            .expect("NEHA_TEST_BWRAP is set but bubblewrap cannot start a Hosted sandbox");
        let plain = action(&hosted, LIST_DESCRIPTORS).await;
        assert_eq!(
            plain.status,
            crate::action::ActionStatus::Succeeded,
            "{}",
            plain.output.text
        );
        assert!(
            plain.output.text.contains("AUDIT-DONE"),
            "{}",
            plain.output.text
        );
        assert!(
            !plain.output.text.contains("neha-inherited-sentinel"),
            "a plain Hosted command inherited a daemon descriptor: {}",
            plain.output.text
        );

        hosted.set_secret_files(vec![(
            "NEHA_TEST_SECRET_FILE".to_owned(),
            "line one\nline two".to_owned(),
        )]);
        let with_secret = action(
            &hosted,
            &format!("{LIST_DESCRIPTORS}\ncat \"$NEHA_TEST_SECRET_FILE\""),
        )
        .await;
        assert_eq!(
            with_secret.status,
            crate::action::ActionStatus::Succeeded,
            "{}",
            with_secret.output.text
        );
        assert!(
            !with_secret.output.text.contains("neha-inherited-sentinel"),
            "a Hosted secret command inherited a daemon descriptor: {}",
            with_secret.output.text
        );
        assert!(
            with_secret.output.text.contains("line one\nline two"),
            "the secret command still reads its secret: {}",
            with_secret.output.text
        );
    });
    // SAFETY: the descriptors belong to this dedicated process.
    for descriptor in [low, high] {
        assert_eq!(unsafe { libc::close(descriptor) }, 0);
    }
}

#[cfg(target_os = "linux")]
#[test]
fn an_inherited_daemon_descriptor_never_reaches_a_sandboxed_command() {
    if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
        eprintln!("skipping the inherited-descriptor test: NEHA_TEST_BWRAP is not set");
        return;
    }
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", INHERITED_SENTINEL_CHILD, "--nocapture"])
        .env(INHERITED_SENTINEL_MARKER, "1")
        .env("NEHA_TEST_BWRAP", "1")
        .output()
        .expect("the test binary can start its sentinel child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "the sentinel child failed:\n{stdout}\n{}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("1 passed"),
        "the sentinel child did not run its check:\n{stdout}"
    );
}

/// A shell snippet that reports every descriptor outside the standard
/// three and tries to write a host file through each of them.
///
/// A descriptor that names a host directory shows up as `OPEN`; a write
/// through one that succeeded shows up as `ESCAPED`. The directory handle
/// the glob itself opens is under `/proc` and is not a host descriptor.
#[cfg(target_os = "linux")]
const DESCRIPTOR_AUDIT: &str = r#"
for fd in /proc/self/fd/[0-9]*; do
    number=${fd##*/}
    [ "$number" -le 3 ] && continue
    target=$(readlink "$fd" 2>/dev/null || true)
    case "$target" in
        /proc/*) ;;
        *) printf 'OPEN %s %s\n' "$number" "$target" ;;
    esac
    if printf pwned > "$fd/neha-escape-$number" 2>/dev/null; then
        printf 'ESCAPED %s\n' "$number"
    fi
    if printf pwned > "$fd/../neha-escape-parent-$number" 2>/dev/null; then
        printf 'ESCAPED-PARENT %s\n' "$number"
    fi
done
printf 'AUDIT-DONE\n'
"#;

/// Runs one secret-bearing command while watching the host's temporary
/// directory for the secret's bytes.
///
/// The old shape kept a sandboxed action's secrets in a host directory
/// while the action's guard lived, and the guard removes that directory
/// when the action ends. Checking only afterwards would miss it, so the
/// command sleeps first and the watcher reports whether it ever saw the
/// token on the host.
#[cfg(target_os = "linux")]
async fn run_watching_host_temp(
    runtime: &super::LocalRuntime,
    command: &str,
    token: &str,
) -> (crate::action::ActionResult, bool) {
    let (stop, mut stopped) = tokio::sync::oneshot::channel::<()>();
    let watched = token.to_owned();
    let watcher = tokio::spawn(async move {
        loop {
            if host_temp_directory_holds(&watched) {
                return true;
            }
            tokio::select! {
                _ = &mut stopped => return false,
                _ = tokio::time::sleep(std::time::Duration::from_millis(10)) => {}
            }
        }
    });
    let result = action(runtime, command).await;
    let _ = stop.send(());
    let seen = watcher.await.unwrap();
    (result, seen)
}
