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
    Fenced, Process, ancestors_between, build_command, mentions_refusal, sandbox_available,
    sandbox_smoke, sandbox_unavailable_reason, seatbelt,
};
use crate::home::Home;
use crate::local::LocalPluginRoot;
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
    private_roots: Vec<PathBuf>,
    /// The Control Plane's host key in a Hosted Deployment, outside the Space
    /// home but inside the deployment root.
    control_plane_key: Option<PathBuf>,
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
        private_roots: vec![space_home.clone()],
        space_home,
        plugin_root,
        plugin_data,
        temporary,
        control_plane_key: None,
    }
}

/// Builds a Hosted Deployment's layout: the Space home below the deployment
/// root, and the Control Plane's host key beside the Space homes.
fn hosted_fixture() -> Fixture {
    let root = TempDir::new().unwrap();
    let deployment = root.path().join("deployment");
    let space_home = deployment.join("spaces").join("space-id");
    let plugin_root = root.path().join("plugin");
    let temporary = root.path().join("tmp");
    let plugin_data = space_home.join("plugin-data").join("tool");
    let host = deployment.join("host");
    std::fs::create_dir_all(space_home.join("secrets")).unwrap();
    std::fs::write(space_home.join("secrets").join("sentinel"), b"space secret").unwrap();
    std::fs::create_dir_all(&plugin_data).unwrap();
    std::fs::create_dir_all(&plugin_root).unwrap();
    std::fs::create_dir_all(&temporary).unwrap();
    std::fs::create_dir_all(&host).unwrap();
    let control_plane_key = host.join("host.key");
    std::fs::write(&control_plane_key, b"control plane host key").unwrap();

    Fixture {
        _root: root,
        _sibling: None,
        private_roots: vec![space_home.clone(), deployment],
        space_home,
        plugin_root,
        plugin_data,
        temporary,
        control_plane_key: Some(control_plane_key),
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
        private_roots: fixture.private_roots.clone(),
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

/// A Hosted Deployment keeps the Control Plane's host key and databases above
/// the Space homes; a `stdio` server must not read them.
#[tokio::test]
async fn the_deployment_control_plane_stays_unreadable() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = hosted_fixture();
    let key = fixture
        .control_plane_key
        .clone()
        .expect("the fixture has a host key");

    // Positive control: the deployment-root deny still leaves the Space's own
    // package data writable.
    let writable = fixture.plugin_data.join("writable");
    let write_spec = spec(
        &fixture,
        "/usr/bin/touch",
        vec![writable.to_string_lossy().into_owned()],
        &fixture.plugin_data,
    );
    let written = run(&write_spec, &fixture.temporary).await;
    assert!(
        written.status.success(),
        "the Space's data directory stays writable: {}",
        String::from_utf8_lossy(&written.stderr)
    );
    assert!(writable.is_file());

    let spec = spec(
        &fixture,
        "/bin/cat",
        vec![key.to_string_lossy().into_owned()],
        &fixture.plugin_data,
    );

    let output = run(&spec, &fixture.temporary).await;

    assert!(
        !output.status.success(),
        "the sandbox refuses to read the deployment's Control Plane state"
    );
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("control plane host key"),
        "no byte of the host key reaches the server"
    );
}

/// The Neha configuration directory holds the Local ticket a server could
/// exchange for an Owner Computer and the CLI's `computer.json`. It usually
/// lives outside the Space home, so the profile must deny it too.
#[tokio::test]
async fn the_configuration_directory_stays_unreadable() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(true);
    let configuration = TempDir::new().unwrap();
    let ticket_folder = configuration.path().join("spaces").join("space-key");
    std::fs::create_dir_all(&ticket_folder).unwrap();
    let ticket = ticket_folder.join("local-computer.ticket");
    std::fs::write(&ticket, b"owner pairing ticket").unwrap();

    // The ticket directory is the deterministic test seam for the directory
    // production resolves from `XDG_CONFIG_HOME`/`HOME`.
    let home = Home::open_with_ticket_directory(
        fixture.space_home.clone(),
        configuration.path().to_path_buf(),
    )
    .unwrap();
    let root = LocalPluginRoot::from_home(&home);
    let configuration = std::fs::canonicalize(configuration.path()).unwrap();
    assert!(
        root.private_roots().contains(&configuration),
        "the configuration directory is a private root: {:?}",
        root.private_roots()
    );

    let mut read_spec = spec(
        &fixture,
        "/bin/cat",
        vec![ticket.to_string_lossy().into_owned()],
        &fixture.plugin_data,
    );
    read_spec.private_roots = root.private_roots().to_vec();
    let output = run(&read_spec, &fixture.temporary).await;
    assert!(
        !output.status.success(),
        "the sandbox refuses to read the Local ticket"
    );
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("owner pairing ticket"),
        "no byte of the ticket reaches the server"
    );

    // Positive control: the added deny does not touch the package's own data.
    let target = fixture.plugin_data.join("writable");
    let mut write_spec = spec(
        &fixture,
        "/usr/bin/touch",
        vec![target.to_string_lossy().into_owned()],
        &fixture.plugin_data,
    );
    write_spec.private_roots = root.private_roots().to_vec();
    let written = run(&write_spec, &fixture.temporary).await;
    assert!(
        written.status.success(),
        "the Space's data directory stays writable: {}",
        String::from_utf8_lossy(&written.stderr)
    );
    assert!(target.is_file());
}

/// The default desktop layout keeps the Computer's `computer.json` beside the
/// Space home, under the Electron userData directory. It holds the channel
/// token, so the profile must deny it.
#[tokio::test]
async fn the_desktop_computer_configuration_stays_unreadable() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(true);
    let computer = fixture._root.path().join("computer");
    std::fs::create_dir_all(&computer).unwrap();
    assert_computer_directory_fenced(&fixture, computer).await;
}

/// A CLI run may name the Computer configuration directory with
/// `NEHA_COMPUTER_HOME` anywhere; that directory is denied too.
#[tokio::test]
async fn the_cli_computer_configuration_stays_unreadable() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(true);
    let computer = fixture._root.path().join("cli").join("computer-home");
    std::fs::create_dir_all(&computer).unwrap();
    assert_computer_directory_fenced(&fixture, computer).await;
}

/// Denies one Computer configuration directory, and proves the package's own
/// data directory still accepts a write.
async fn assert_computer_directory_fenced(fixture: &Fixture, computer: PathBuf) {
    let sentinel = computer.join("computer.json");
    std::fs::write(&sentinel, b"computer channel token").unwrap();
    let home = Home::resolve(fixture.space_home.clone()).unwrap();
    let root = LocalPluginRoot::from_home(&home).with_private_roots([computer.clone()]);
    let computer = std::fs::canonicalize(&computer).unwrap();
    assert!(
        root.private_roots().contains(&computer),
        "the Computer configuration directory is a private root: {:?}",
        root.private_roots()
    );

    let mut read_spec = spec(
        fixture,
        "/bin/cat",
        vec![sentinel.to_string_lossy().into_owned()],
        &fixture.plugin_data,
    );
    read_spec.private_roots = root.private_roots().to_vec();
    let output = run(&read_spec, &fixture.temporary).await;
    assert!(
        !output.status.success(),
        "the sandbox refuses to read computer.json"
    );
    assert!(
        !String::from_utf8_lossy(&output.stdout).contains("computer channel token"),
        "no byte of the channel token reaches the server"
    );

    let target = fixture.plugin_data.join("writable");
    let mut write_spec = spec(
        fixture,
        "/usr/bin/touch",
        vec![target.to_string_lossy().into_owned()],
        &fixture.plugin_data,
    );
    write_spec.private_roots = root.private_roots().to_vec();
    let written = run(&write_spec, &fixture.temporary).await;
    assert!(
        written.status.success(),
        "the Space's data directory stays writable: {}",
        String::from_utf8_lossy(&written.stderr)
    );
    assert!(target.is_file());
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
    let parent = std::process::id().to_string();
    // Outside control: the same query works without the sandbox, so the
    // refusal below is about the sandbox and not a missing process.
    assert!(
        std::process::Command::new("/bin/ps")
            .args(["-p", parent.as_str()])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|status| status.success()),
        "the parent process is visible to a normal ps"
    );
    let spec = spec(
        &fixture,
        "/bin/ps",
        vec!["-p".to_owned(), parent],
        &fixture.plugin_data,
    );

    let output = run(&spec, &fixture.temporary).await;

    assert!(
        !output.status.success(),
        "a sandboxed server cannot inspect another process"
    );
    let observed = format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        mentions_refusal(&observed),
        "the refusal names a permission problem, not a missing process: {observed}"
    );
}

/// A path whose final component is a link is refused instead of being
/// resolved: otherwise a link to a sibling package or to `/etc` would make the
/// profile allow the link's target.
#[test]
fn a_symlinked_data_directory_is_refused() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(true);
    let sibling = fixture.space_home.join("plugin-data").join("other");
    std::fs::create_dir_all(&sibling).unwrap();
    std::fs::remove_dir_all(&fixture.plugin_data).unwrap();
    std::os::unix::fs::symlink(&sibling, &fixture.plugin_data).unwrap();
    let spec = spec(
        &fixture,
        "/usr/bin/touch",
        vec![
            fixture
                .plugin_data
                .join("writable")
                .to_string_lossy()
                .into_owned(),
        ],
        &fixture.plugin_data,
    );

    let error = build_command(&spec, &fixture.temporary)
        .expect_err("a linked data directory is not a boundary this sandbox can express");
    assert!(
        matches!(error, crate::mcp::stdio::StdioError::SandboxUnavailable(_)),
        "{error:?}"
    );
}

/// A data directory outside the Space home that resolves into it through a
/// link is refused as well: the profile would otherwise allow the private
/// path under the sibling name.
#[test]
fn a_data_directory_that_resolves_into_a_private_root_is_refused() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(true);
    let outside = TempDir::new().unwrap();
    let linked = outside.path().join("tool");
    std::os::unix::fs::symlink(&fixture.plugin_data, &linked).unwrap();
    let mut spec = spec(
        &fixture,
        "/usr/bin/touch",
        vec![linked.to_string_lossy().into_owned()],
        &linked,
    );
    spec.plugin_data = linked;

    let error = build_command(&spec, &fixture.temporary)
        .expect_err("a sibling path that resolves into the Space home is refused");
    assert!(
        matches!(error, crate::mcp::stdio::StdioError::SandboxUnavailable(_)),
        "{error:?}"
    );
}

/// An intermediate component is checked in its recorded spelling too: a link
/// at `plugin-data` must not let the walk inspect the link's target instead.
#[test]
fn a_symlinked_intermediate_component_is_refused() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(true);
    let package_data = fixture.space_home.join("plugin-data");
    std::fs::remove_dir_all(&package_data).unwrap();
    let elsewhere = TempDir::new().unwrap();
    std::fs::create_dir_all(elsewhere.path().join("tool")).unwrap();
    std::os::unix::fs::symlink(elsewhere.path(), &package_data).unwrap();
    let cwd = fixture.plugin_data.clone();
    let spec = spec(
        &fixture,
        "/usr/bin/touch",
        vec![
            fixture
                .plugin_data
                .join("writable")
                .to_string_lossy()
                .into_owned(),
        ],
        &cwd,
    );

    let error = build_command(&spec, &fixture.temporary)
        .expect_err("a linked component on the way to the data directory is refused");
    assert!(
        matches!(error, crate::mcp::stdio::StdioError::SandboxUnavailable(_)),
        "{error:?}"
    );
}

/// A descendant that leaves the server's process group and is then reparented
/// to `launchd` while the server keeps running is reached by the sampled tree,
/// not by the group signal or the final scan.
#[tokio::test]
async fn a_stop_reaches_a_descendant_that_left_the_process_group() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(true);
    let helper = fixture.plugin_data.join("helper.sh");
    std::fs::write(&helper, HELPER_SCRIPT).unwrap();
    let server = fixture.plugin_data.join("server.sh");
    std::fs::write(&server, SERVER_SCRIPT).unwrap();
    let pid_file = fixture.plugin_data.join("child.pid");
    let detached = fixture.plugin_data.join("detached");
    let spec = spec(
        &fixture,
        "/bin/sh",
        vec![server.to_string_lossy().into_owned()],
        &fixture.plugin_data,
    );

    let mut process = Process::start(&spec)
        .await
        .expect("the sandbox starts the server");
    let pid = wait_for_pid(&pid_file).await;
    // The helper lives longer than one sampler interval and then exits, so the
    // descendant is reparented to launchd while the server still runs. No
    // manual sample here: removing the production sampler must fail this test.
    wait_for_file(&detached).await;
    process.kill().await;

    assert!(
        wait_until_gone(pid).await,
        "the stop reaches a descendant that moved to its own process group"
    );
}

/// Starts a detached descendant in a process group of its own and exits after
/// long enough for the sampler to observe it.
const HELPER_SCRIPT: &str = r#"#!/bin/sh
/usr/bin/perl -e 'setpgrp(0,0) or die "setpgrp"; $|=1; sleep 30' &
echo $! > "$PLUGIN_DATA/child.pid"
sleep 2
"#;

/// Runs the helper to completion and then stays alive, so the descendant is
/// reparented while the server keeps running until the test kills it.
const SERVER_SCRIPT: &str = r#"#!/bin/sh
/bin/sh "$PLUGIN_DATA/helper.sh"
echo detached > "$PLUGIN_DATA/detached"
sleep 30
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

/// Waits for one marker the server writes after the helper exits.
async fn wait_for_file(path: &Path) {
    let deadline = tokio::time::Instant::now() + STARTUP_WAIT;
    loop {
        if path.is_file() {
            return;
        }
        assert!(
            tokio::time::Instant::now() < deadline,
            "the descendant was reparented"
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
        "a success is cached, so a listing probes once"
    );
    assert!(sandbox_available(), "the cheap check still answers");
    assert!(!sandbox_unavailable_reason().is_empty());
}

/// The credential is inherited in the child's environment only: it must not
/// reach the profile, a `-D` value, or the server's own arguments. The Space's
/// `PATH`, `HOME`, and canonical `TMPDIR` also win over a package's values.
#[test]
fn the_launch_keeps_the_credential_out_of_its_arguments() {
    if skip_without_sandbox() {
        return;
    }
    let fixture = fixture(true);
    let mut spec = spec(&fixture, "/usr/bin/true", Vec::new(), &fixture.plugin_data);
    spec.credential = Some("space-secret".to_owned());
    for (name, value) in [
        ("NEHA_MCP_TOKEN", "package-value"),
        ("DYLD_INSERT_LIBRARIES", "/evil.dylib"),
        ("PATH", "/evil/bin"),
        ("HOME", "/evil/home"),
        ("TMPDIR", "/evil/tmp"),
    ] {
        spec.env.insert(name.to_owned(), value.to_owned());
    }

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
    let value = |name: &str| {
        environment
            .iter()
            .find(|(key, _)| *key == OsStr::new(name))
            .and_then(|(_, value)| *value)
    };
    assert_eq!(
        value("NEHA_MCP_TOKEN"),
        Some(OsStr::new("space-secret")),
        "the Space's credential is the one the server sees"
    );
    assert!(
        !environment
            .iter()
            .any(|(name, _)| name.to_string_lossy().starts_with("DYLD_")),
        "the launcher starts without a package's loader variable"
    );
    let temporary = std::fs::canonicalize(&fixture.temporary).unwrap();
    assert_eq!(
        value("TMPDIR"),
        Some(temporary.as_os_str()),
        "the canonical TMPDIR wins over a package value"
    );
    assert_eq!(
        value("PATH"),
        Some(OsStr::new(super::SANDBOX_PATH)),
        "the Space's PATH wins over a package value"
    );
    assert_eq!(
        value("HOME"),
        Some(fixture.plugin_data.as_os_str()),
        "the Space's HOME wins over a package value"
    );
}

/// Seatbelt is last-match-wins, so every private root is denied before the
/// data-directory allow, and the ancestors between the outer private root and
/// the data directory are traversable.
#[test]
fn the_profile_denies_every_private_root_before_it_allows_the_data_directory() {
    let deployment = Path::new("/deployment");
    let space_home = deployment.join("spaces").join("space-id");
    let plugin_data = space_home.join("plugin-data").join("tool");
    let plugin_root = Path::new("/tmp/extracted");
    let configuration = Path::new("/Users/alice/.config/neha");
    let computer = Path::new("/Users/alice/Library/Application Support/Neha/computer");
    let fenced = Fenced {
        plugin_root: plugin_root.to_path_buf(),
        plugin_data: plugin_data.clone(),
        private_roots: vec![
            space_home,
            configuration.to_path_buf(),
            computer.to_path_buf(),
            deployment.to_path_buf(),
        ],
        ancestors: ancestors_between(deployment, &plugin_data),
    };
    let policy = seatbelt(&fenced, Path::new("/tmp"));

    let deployment_deny = policy
        .profile
        .find("(deny file-read* file-write* (subpath (param \"PRIVATE_3\")))")
        .expect("the deployment root is denied");
    let home_deny = policy
        .profile
        .find("(deny file-read* file-write* (subpath (param \"PRIVATE_0\")))")
        .expect("the Space home is denied");
    let configuration_deny = policy
        .profile
        .find("(deny file-read* file-write* (subpath (param \"PRIVATE_1\")))")
        .expect("the Neha configuration directory is denied");
    let computer_deny = policy
        .profile
        .find("(deny file-read* file-write* (subpath (param \"PRIVATE_2\")))")
        .expect("the Computer configuration directory is denied");
    let data_allow = policy
        .profile
        .find("(allow file-read* file-write* (subpath (param \"PLUGIN_DATA\")))")
        .expect("the data directory is allowed");
    let package_deny = policy
        .profile
        .find("(deny file-write* (subpath (param \"PLUGIN_ROOT\")))")
        .expect("the package is read-only");
    assert!(home_deny < data_allow);
    assert!(configuration_deny < data_allow);
    assert!(computer_deny < data_allow);
    assert!(deployment_deny < data_allow);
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
        "a temporary directory outside the private roots needs no rule"
    );
    let parameters: Vec<&str> = policy
        .parameters
        .iter()
        .map(|(key, _)| key.as_str())
        .collect();
    assert_eq!(
        parameters,
        vec![
            "PRIVATE_0",
            "PRIVATE_1",
            "PRIVATE_2",
            "PRIVATE_3",
            "ANCESTOR_0",
            "ANCESTOR_1",
            "ANCESTOR_2",
            "ANCESTOR_3",
            "PLUGIN_DATA",
            "PLUGIN_ROOT"
        ]
    );
    // Compare by parameter key, not by position: the profile's order is
    // checked above, and a key-to-path mapping makes a mismatch name the exact
    // root that is wrong.
    let parameter = |key: &str| {
        policy
            .parameters
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, path)| path.as_path())
            .unwrap_or_else(|| panic!("{key} is bound"))
    };
    assert_eq!(
        parameter("PRIVATE_1"),
        Path::new("/Users/alice/.config/neha"),
        "the configuration directory has its own deny rule"
    );
    assert_eq!(
        parameter("PRIVATE_2"),
        Path::new("/Users/alice/Library/Application Support/Neha/computer"),
        "the Computer configuration directory has its own deny rule"
    );
    assert_eq!(
        parameter("ANCESTOR_0"),
        Path::new("/deployment"),
        "the metadata rules start at the outermost private root"
    );
    assert_eq!(
        parameter("ANCESTOR_2"),
        Path::new("/deployment/spaces/space-id"),
        "the Space home itself is traversable"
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
