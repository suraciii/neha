//! macOS Seatbelt launch tests.
//!
//! The launch tests run the real `/usr/bin/sandbox-exec` with trusted system
//! programs; they skip on a machine that does not have it. The policy tests
//! read the profile this module builds and need no sandbox.

use std::collections::BTreeMap;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use tempfile::TempDir;

use super::{
    Process, build_command, sandbox_available, sandbox_smoke, sandbox_unavailable_reason, seatbelt,
};
use crate::mcp::stdio::StdioSpec;

/// The time a launch test waits for a server it started to report a pid.
const STARTUP_WAIT: Duration = Duration::from_secs(5);

/// The time a launch test waits for a killed process to disappear.
const CLEANUP_WAIT: Duration = Duration::from_secs(3);

/// A Space home, package root, and data directory one test owns.
struct Fixture {
    _root: TempDir,
    /// Another temporary directory, so a sibling data directory outlives it.
    _sibling: Option<TempDir>,
    space_home: PathBuf,
    plugin_root: PathBuf,
    plugin_data: PathBuf,
    temporary: PathBuf,
}

/// Builds the directories a launch expects, with a secret in the Space home.
///
/// `nested` puts the data directory below the Space's home the way an installed
/// package keeps it; otherwise the data directory is a sibling temporary
/// directory, which is also a shape a test may name.
fn fixture(nested: bool) -> Fixture {
    let root = TempDir::new().unwrap();
    let space_home = root.path().join("space");
    let plugin_root = root.path().join("plugin");
    let temporary = root.path().join("tmp");
    std::fs::create_dir_all(space_home.join("secrets")).unwrap();
    std::fs::write(space_home.join("secrets").join("sentinel"), b"space secret").unwrap();
    std::fs::create_dir_all(&plugin_root).unwrap();
    std::fs::create_dir_all(&temporary).unwrap();
    let (plugin_data, sibling) = if nested {
        let data = space_home.join("plugin-data").join("tool");
        std::fs::create_dir_all(&data).unwrap();
        (data, None)
    } else {
        let data = TempDir::new().unwrap();
        (data.path().to_path_buf(), Some(data))
    };

    Fixture {
        _root: root,
        _sibling: sibling,
        space_home,
        plugin_root,
        plugin_data,
        temporary,
    }
}

/// One specification that starts `command` with the fixture's roots.
fn spec(fixture: &Fixture, command: &str, args: Vec<String>, cwd: &Path) -> StdioSpec {
    StdioSpec {
        command: PathBuf::from(command),
        args,
        env: BTreeMap::new(),
        cwd: cwd.to_path_buf(),
        plugin_root: fixture.plugin_root.clone(),
        plugin_data: fixture.plugin_data.clone(),
        space_home: fixture.space_home.clone(),
        credential: None,
        package_guard: None,
    }
}

/// Runs one built launch to completion, keeping its output.
async fn run(spec: &StdioSpec, temporary: &Path) -> std::process::Output {
    let mut command = build_command(spec, temporary).expect("the launch is built");
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let child = command.spawn().expect("sandbox-exec starts");
    child.wait_with_output().await.expect("the command ends")
}

/// Whether this machine can start these tests at all.
fn skip_without_sandbox() -> bool {
    if sandbox_available() {
        false
    } else {
        eprintln!("skipping the Seatbelt test: sandbox-exec is not available");
        true
    }
}

#[tokio::test]
async fn a_nested_data_directory_is_writable() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(true);
    let target = fixture.plugin_data.join("writable");
    let spec = spec(
        &fixture,
        "/usr/bin/touch",
        vec![target.to_string_lossy().into_owned()],
        &fixture.plugin_data,
    );

    let output = run(&spec, &fixture.temporary).await;

    assert!(
        output.status.success(),
        "the sandbox lets the server write its data directory: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(target.is_file(), "the server's file exists");
}

#[tokio::test]
async fn a_sibling_data_directory_is_writable() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(false);
    let target = fixture.plugin_data.join("writable");
    let spec = spec(
        &fixture,
        "/usr/bin/touch",
        vec![target.to_string_lossy().into_owned()],
        &fixture.plugin_data,
    );

    let output = run(&spec, &fixture.temporary).await;

    assert!(
        output.status.success(),
        "a data directory outside the Space home is writable: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(target.is_file());
}

#[tokio::test]
async fn the_space_secrets_stay_unreadable() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(true);
    let secret = fixture.space_home.join("secrets").join("sentinel");
    let spec = spec(
        &fixture,
        "/bin/cat",
        vec![secret.to_string_lossy().into_owned()],
        &fixture.plugin_data,
    );

    let output = run(&spec, &fixture.temporary).await;

    assert!(
        !output.status.success(),
        "the sandbox refuses to read the Space's secrets"
    );
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("space secret"),
        "no byte of the secret reaches the server"
    );
}

#[tokio::test]
async fn the_package_directory_stays_unwritable() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(true);
    let target = fixture.plugin_root.join("forbidden");
    let spec = spec(
        &fixture,
        "/usr/bin/touch",
        vec![target.to_string_lossy().into_owned()],
        &fixture.plugin_data,
    );

    let output = run(&spec, &fixture.temporary).await;

    assert!(
        !output.status.success(),
        "the sandbox refuses to write the extracted package"
    );
    assert!(!target.exists(), "the package stays as it was");
}

#[tokio::test]
async fn another_process_cannot_be_inspected() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(true);
    let spec = spec(
        &fixture,
        "/bin/ps",
        vec!["-p".to_owned(), std::process::id().to_string()],
        &fixture.plugin_data,
    );

    let output = run(&spec, &fixture.temporary).await;

    assert!(
        !output.status.success(),
        "a sandboxed server cannot inspect another process: {}",
        String::from_utf8_lossy(&output.stdout)
    );
}

/// A descendant that leaves the server's process group is reached by the
/// recorded tree, not by the group signal.
#[tokio::test]
async fn a_stop_reaches_a_descendant_that_left_the_process_group() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(true);
    let script = fixture.plugin_data.join("server.sh");
    std::fs::write(&script, DESCENDANT_SCRIPT).unwrap();
    let pid_file = fixture.plugin_data.join("child.pid");
    let spec = spec(
        &fixture,
        "/bin/sh",
        vec![script.to_string_lossy().into_owned()],
        &fixture.plugin_data,
    );

    let mut process = Process::start(&spec)
        .await
        .expect("the sandbox starts the server");
    let pid = wait_for_pid(&pid_file).await;
    // Record the descendant before the stop looks at the tree; a production
    // launch's sampler does the same on its own cadence.
    process.tree.lock().unwrap().sample();
    process.kill().await;

    assert!(
        wait_until_gone(pid).await,
        "the stop reaches a descendant that moved to its own process group"
    );
}

/// The script starts a child in a process group of its own and reports it.
const DESCENDANT_SCRIPT: &str = r#"#!/bin/sh
/usr/bin/perl -e 'setpgrp(0,0) or die "setpgrp"; $|=1; sleep 30' &
echo $! > "$PLUGIN_DATA/child.pid"
wait
"#;

/// Waits for the script to report its child's process id.
async fn wait_for_pid(path: &Path) -> u32 {
    let deadline = tokio::time::Instant::now() + STARTUP_WAIT;
    loop {
        if let Ok(text) = std::fs::read_to_string(path)
            && let Ok(pid) = text.trim().parse::<u32>()
        {
            return pid;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the descendant reported its process id"
        );
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

/// Waits for a killed process to be gone, or for the kernel to report it gone.
async fn wait_until_gone(pid: u32) -> bool {
    let deadline = tokio::time::Instant::now() + CLEANUP_WAIT;
    loop {
        // SAFETY: signal 0 only asks the kernel whether the process exists.
        if unsafe { libc::kill(pid as i32, 0) } != 0 {
            return true;
        }
        if tokio::time::Instant::now() >= deadline {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
}

#[test]
fn the_sandbox_smoke_check_answers_whether_a_probe_can_start() {
    if skip_without_sandbox() {
        return;
    }
    assert!(
        sandbox_smoke(),
        "this environment's Seatbelt sandbox starts a trusted program"
    );
    assert!(
        sandbox_smoke(),
        "the answer is cached, so a listing probes once"
    );
    assert!(sandbox_available(), "the cheap check still answers");
    assert!(!sandbox_unavailable_reason().is_empty());
}

/// The credential is inherited in the child's environment only: it must not
/// reach the profile, a `-D` value, or the server's own arguments.
#[test]
fn the_launch_keeps_the_credential_out_of_its_arguments() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(true);
    let mut spec = spec(&fixture, "/usr/bin/true", Vec::new(), &fixture.plugin_data);
    spec.credential = Some("space-secret".to_owned());
    spec.env
        .insert("NEHA_MCP_TOKEN".to_owned(), "package-value".to_owned());
    spec.env
        .insert("DYLD_INSERT_LIBRARIES".to_owned(), "/evil.dylib".to_owned());

    let command = build_command(&spec, &fixture.temporary).expect("the launch is built");
    let command = command.as_std();
    let arguments: Vec<String> = command
        .get_args()
        .map(|argument| argument.to_string_lossy().into_owned())
        .collect();
    assert!(
        arguments
            .iter()
            .all(|argument| !argument.contains("space-secret")),
        "the credential is never an argument: {arguments:?}"
    );
    assert!(
        arguments
            .iter()
            .all(|argument| !argument.contains("DYLD_INSERT_LIBRARIES")),
        "a package's loader variable never reaches the sandbox launcher"
    );

    let environment: Vec<(&OsStr, Option<&OsStr>)> = command.get_envs().collect();
    assert!(
        environment.iter().any(|(name, value)| {
            *name == OsStr::new("NEHA_MCP_TOKEN") && *value == Some(OsStr::new("space-secret"))
        }),
        "the Space's credential is the one the server sees"
    );
    assert!(
        environment
            .iter()
            .all(|(name, _)| !name.to_string_lossy().starts_with("DYLD_")),
        "the launcher starts without a package's loader variable"
    );
    let temporary = std::fs::canonicalize(&fixture.temporary).unwrap();
    assert!(
        environment
            .iter()
            .any(|(name, value)| *name == OsStr::new("TMPDIR")
                && *value == Some(temporary.as_os_str())),
        "TMPDIR is the launch's canonical private directory"
    );
}

/// Seatbelt is last-match-wins, so the data-directory allow must come after
/// the Space-home deny and before the package's read-only rule.
#[test]
fn the_profile_denies_the_home_before_it_allows_the_data_directory() {
    let space_home = Path::new("/space");
    let plugin_root = Path::new("/tmp/extracted");
    let plugin_data = space_home.join("plugin-data").join("tool");
    let temporary = Path::new("/tmp");
    let policy = seatbelt(space_home, &plugin_data, plugin_root, temporary);

    let home_deny = policy
        .profile
        .find("(deny file-read* file-write* (subpath (param \"SPACE_HOME\")))")
        .expect("the home is denied");
    let data_allow = policy
        .profile
        .find("(allow file-read* file-write* (subpath (param \"PLUGIN_DATA\")))")
        .expect("the data directory is allowed");
    let package_deny = policy
        .profile
        .find("(deny file-write* (subpath (param \"PLUGIN_ROOT\")))")
        .expect("the package is read-only");
    let metadata = policy
        .profile
        .find("ANCESTOR_0")
        .expect("the nested data directory's ancestors are traversable");
    assert!(home_deny < metadata, "the order the profile states");
    assert!(metadata < data_allow);
    assert!(data_allow < package_deny);
    assert!(
        policy
            .profile
            .contains("(allow process-info* (target same-sandbox))"),
        "a server may inspect only its own sandbox"
    );
    assert!(
        policy.profile.contains("(deny signal (target others))"),
        "a server cannot signal another process"
    );
    assert!(
        !policy.profile.contains("TMP_ROOT"),
        "a temporary directory outside the home needs no rule"
    );
    let parameters: Vec<&str> = policy
        .parameters
        .iter()
        .map(|(key, _)| key.as_str())
        .collect();
    assert_eq!(
        parameters,
        vec![
            "SPACE_HOME",
            "ANCESTOR_0",
            "ANCESTOR_1",
            "PLUGIN_DATA",
            "PLUGIN_ROOT"
        ]
    );
    assert_eq!(
        policy.parameters[1].1,
        Path::new("/space"),
        "the ancestor rules run outermost first"
    );
    assert_eq!(
        policy.parameters[2].1,
        Path::new("/space/plugin-data"),
        "the nested package data parent is traversable"
    );
}

/// A data directory that resolves into the record, the secrets, File bytes,
/// runtime state, or a Workspace is refused before a profile names it.
#[test]
fn a_data_directory_inside_the_space_secrets_is_refused() {
    let space_home = Path::new("/space");
    for name in ["db", "secrets", "blobs", "state", "workspaces"] {
        let plugin_data = space_home.join(name).join("tool");
        let error = super::check_data_directory(space_home, &plugin_data)
            .expect_err("a private Space directory cannot hold package data");
        assert!(matches!(error, crate::mcp::stdio::StdioError::Unusable(_)));
    }
    assert!(
        super::check_data_directory(space_home, &space_home.join("plugin-data").join("tool"))
            .is_ok()
    );
    assert!(
        super::check_data_directory(space_home, space_home).is_err(),
        "the Space home itself is not a package data directory"
    );
}
