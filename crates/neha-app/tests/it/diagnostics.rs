//! Tests for the structured diagnostics a started process emits.

use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::{Duration, Instant};

const BIN: &str = env!("CARGO_BIN_EXE_neha");
const WAIT: Duration = Duration::from_secs(10);

/// A reader closing the pipe early ends the CLI quietly: the broken-pipe
/// writer must not panic through `std::io::stdio` or print a panic diagnostic.
#[cfg(unix)]
#[test]
fn a_closed_stdout_pipe_ends_the_cli_without_a_panic_diagnostic() {
    let home = tempfile::tempdir().expect("a temporary configuration directory");
    let mut child = Command::new(BIN)
        .args(["computer", "pairings"])
        .env("NEHA_COMPUTER_HOME", home.path())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("the CLI starts");
    // Closing the read end before the child writes makes its first stdout
    // write fail with BrokenPipe.
    drop(child.stdout.take());
    let output = child.wait_with_output().expect("the CLI exits");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "a closed stdout pipe is a clean exit: {stderr}"
    );
    assert!(
        !stderr.contains("panicked") && !stderr.contains("diag.panic"),
        "the CLI must not panic on a closed pipe: {stderr}"
    );
    assert!(
        !stderr.contains("Broken pipe"),
        "the CLI must not report the closed pipe as an error: {stderr}"
    );
}

/// A running Space whose stdout and stderr the test reads line by line.
struct Served {
    child: Child,
    stdout: Receiver<String>,
    stdout_lines: Vec<String>,
    stderr: Receiver<String>,
}

impl Served {
    /// Reads stdout until the Space prints its invitation.
    fn start(mut self) -> Self {
        self.stdout_lines = self
            .read_stdout_until(|line| line.starts_with("Setup: "))
            .expect("a fresh Deployment prints its setup link");
        self
    }

    fn read_stdout_until(&mut self, predicate: impl Fn(&str) -> bool) -> Option<Vec<String>> {
        let deadline = Instant::now() + WAIT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(
                !remaining.is_zero(),
                "stdout stopped before the expected line"
            );
            match self.stdout.recv_timeout(remaining) {
                Ok(line) => {
                    self.stdout_lines.push(line.clone());
                    if predicate(&line) {
                        return Some(std::mem::take(&mut self.stdout_lines));
                    }
                }
                Err(RecvTimeoutError::Timeout) => return None,
                Err(RecvTimeoutError::Disconnected) => return None,
            }
        }
    }

    /// Sends SIGTERM and returns every stderr line up to the empty queue.
    #[cfg(unix)]
    fn stop(mut self) -> (Vec<String>, std::process::ExitStatus) {
        let status = Command::new("kill")
            .args(["-TERM", &self.child.id().to_string()])
            .status()
            .expect("kill runs");
        assert!(status.success(), "SIGTERM is delivered");

        let deadline = Instant::now() + WAIT;
        let status = loop {
            if let Some(status) = self.child.try_wait().expect("wait works") {
                break status;
            }
            assert!(
                Instant::now() < deadline,
                "serve did not stop after SIGTERM"
            );
            std::thread::sleep(Duration::from_millis(5));
        };

        let mut lines = Vec::new();
        let deadline = Instant::now() + WAIT;
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            assert!(!remaining.is_zero(), "stderr did not close after the stop");
            match self.stderr.recv_timeout(remaining) {
                Ok(line) => lines.push(line),
                Err(RecvTimeoutError::Disconnected) => break,
                Err(RecvTimeoutError::Timeout) => {
                    // The reader thread closes the channel when the child's
                    // stderr closes; the child is gone, so the channel is
                    // empty once the reader has caught up.
                    break;
                }
            }
        }

        (lines, status)
    }
}

impl Drop for Served {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn command(home: &Path, args: &[&str], envs: &[(&str, &str)]) -> Command {
    let mut command = Command::new(BIN);
    command
        .args(args)
        .env("NEHA_HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env("NEHA_CREDENTIAL", home.join("credential.json"))
        .env_remove("NEHA_LOG")
        .env_remove("NEHA_LOG_FORMAT")
        .env_remove("NEHA_ENV")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (key, value) in envs {
        command.env(key, value);
    }
    command
}

fn spawn_serve(home: &Path, envs: &[(&str, &str)]) -> Served {
    let mut child = command(home, &["serve", "--port", "0"], envs)
        .spawn()
        .expect("neha serve starts");
    let stdout = child.stdout.take().expect("serve stdout");
    let stderr = child.stderr.take().expect("serve stderr");
    let stdout = line_reader(stdout);
    let stderr = line_reader(stderr);
    Served {
        child,
        stdout,
        stdout_lines: Vec::new(),
        stderr,
    }
}

fn line_reader(stream: impl std::io::Read + Send + 'static) -> Receiver<String> {
    let (lines, received) = mpsc::channel();
    std::thread::spawn(move || {
        for line in BufReader::new(stream).lines().map_while(Result::ok) {
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    received
}

fn parse(lines: &[String]) -> Vec<serde_json::Value> {
    lines
        .iter()
        .map(|line| {
            serde_json::from_str(line)
                .unwrap_or_else(|error| panic!("stderr line is not JSON: {line}: {error}"))
        })
        .collect()
}

fn event<'a>(events: &'a [serde_json::Value], name: &str) -> &'a serde_json::Value {
    events
        .iter()
        .find(|event| event["event"] == name)
        .unwrap_or_else(|| panic!("no `{name}` event in {events:?}"))
}

/// Runs a command that must exit on its own, and fails instead of hanging.
fn run(home: &Path, args: &[&str], envs: &[(&str, &str)]) -> Output {
    let mut child = command(home, args, envs).spawn().expect("neha starts");
    let stdout = child.stdout.take().expect("stdout");
    let stderr = child.stderr.take().expect("stderr");
    let stdout = std::thread::spawn(move || {
        let mut stdout = stdout;
        let mut bytes = Vec::new();
        let _ = std::io::copy(&mut stdout, &mut bytes);
        bytes
    });
    let stderr = std::thread::spawn(move || {
        let mut stderr = stderr;
        let mut bytes = Vec::new();
        let _ = std::io::copy(&mut stderr, &mut bytes);
        bytes
    });

    let deadline = Instant::now() + WAIT;
    let status = loop {
        if let Some(status) = child.try_wait().expect("wait works") {
            break status;
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            panic!("the command did not exit; it probably started serving");
        }
        std::thread::sleep(Duration::from_millis(5));
    };

    Output {
        status,
        stdout: stdout.join().expect("stdout reader"),
        stderr: stderr.join().expect("stderr reader"),
    }
}

/// Sends one HTTP/1.1 GET and returns the whole response text.
fn http_get(address: &str, path: &str, token: &str, host: &str) -> String {
    use std::io::{Read as _, Write as _};
    let mut stream = std::net::TcpStream::connect(address).expect("connect");
    stream.set_read_timeout(Some(WAIT)).expect("read timeout");
    let request = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nAuthorization: Bearer {token}\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).expect("write");
    let mut response = String::new();
    stream.read_to_string(&mut response).expect("read");
    response
}

#[cfg(unix)]
#[test]
fn metrics_export_no_environment_resource_attributes() {
    let home = tempfile::tempdir().expect("home");
    let token = "metrics-canary-test-token-0123456789";
    let served = spawn_serve(
        home.path(),
        &[
            ("NEHA_LOG", "off"),
            ("NEHA_METRICS_TOKEN", token),
            (
                "OTEL_RESOURCE_ATTRIBUTES",
                "private.customer=CANARY_RESOURCE",
            ),
        ],
    )
    .start();
    let address = served
        .stdout_lines
        .iter()
        .find_map(|line| line.strip_prefix("Neha is listening on http://"))
        .expect("the listening line")
        .to_owned();

    let authority = served
        .stdout_lines
        .iter()
        .find_map(|line| line.strip_prefix("Setup: "))
        .expect("the setup link")
        .to_owned();
    let credential = home.path().join("credential.json");
    let joined = command(
        home.path(),
        &["join", &authority, "--name", "Ada"],
        &[("NEHA_PASSWORD", "correct horse battery")],
    )
    .env("NEHA_CREDENTIAL", &credential)
    .output()
    .expect("setup runs");
    assert!(
        joined.status.success(),
        "setup failed: {}",
        String::from_utf8_lossy(&joined.stderr)
    );
    let authority = served
        .stdout_lines
        .iter()
        .find_map(|line| line.strip_prefix("Setup: "))
        .and_then(|setup| reqwest::Url::parse(setup).ok())
        .map(|url| url.authority().to_owned())
        .expect("the canonical Local authority");
    let response = http_get(&address, "/metrics", token, authority.as_str());
    assert!(response.starts_with("HTTP/1.1 200"), "{response}");
    assert!(
        !response.contains("CANARY_RESOURCE"),
        "an environment resource attribute reached the scrape: {response}"
    );
    assert!(!response.contains("target_info"), "{response}");

    let stopped = served.stop();
    assert!(stopped.1.success());
}

#[cfg(unix)]
#[test]
fn serve_emits_json_start_and_stop_events_after_sigterm() {
    let home = tempfile::tempdir().expect("home");
    let served = spawn_serve(home.path(), &[("NEHA_LOG", "debug")]).start();
    let invite = served
        .stdout_lines
        .iter()
        .find_map(|line| line.strip_prefix("Setup: "))
        .expect("the setup line")
        .to_owned();
    let service = served
        .stdout_lines
        .iter()
        .find_map(|line| line.strip_prefix("Neha is listening on "))
        .expect("the listening line");
    assert!(
        service.starts_with("http://127.0.0.1:"),
        "stdout: {service}"
    );

    // The signal is installed before the Space publishes its address; stopping
    // immediately after the listening line exercises that window.
    let (stderr, status) = served.stop();
    assert!(status.success(), "a SIGTERM stop exits cleanly: {status}");
    let events = parse(&stderr);

    let start = event(&events, "diag.start");
    assert_eq!(start["service"], "neha-space");
    assert_eq!(start["service_version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(start["level"], "DEBUG");
    assert!(start["timestamp"].is_string());

    let stop = event(&events, "space.stop");
    assert_eq!(stop["reason"], "sigterm");
    assert!(stop["uptime_s"].is_number());

    // The setup secret is user-visible output, never a diagnostic field.
    let secret = invite.rsplit('#').next().unwrap_or(&invite);
    assert!(
        !stderr.iter().any(|line| line.contains(secret)),
        "the setup secret appeared on stderr"
    );
}

#[test]
fn serve_stops_cleanly_when_the_desktop_closes_stdin() {
    let home = tempfile::tempdir().expect("home");
    struct KillOnDrop(Child);
    impl Drop for KillOnDrop {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }
    let mut child = KillOnDrop(
        Command::new(BIN)
            .args(["serve", "--port", "0"])
            .env("NEHA_HOME", home.path())
            .env("XDG_CONFIG_HOME", home.path().join("xdg"))
            .env("NEHA_CREDENTIAL", home.path().join("credential.json"))
            .env("NEHA_DESKTOP_STOP_ON_EOF", "1")
            .env("NEHA_LOG", "debug")
            .env_remove("NEHA_LOG_FORMAT")
            .env_remove("NEHA_ENV")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("neha serve starts"),
    );
    let stdout = line_reader(child.0.stdout.take().expect("serve stdout"));
    let stderr = line_reader(child.0.stderr.take().expect("serve stderr"));
    let deadline = Instant::now() + WAIT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "stdout stopped before the setup line");
        match stdout.recv_timeout(remaining) {
            Ok(line) if line.starts_with("Setup: ") => break,
            Ok(_) => {}
            Err(error) => panic!("stdout ended before the setup line: {error}"),
        }
    }

    // Closing the shell's stop pipe asks the Space to drain and exit cleanly.
    drop(child.0.stdin.take());
    let deadline = Instant::now() + WAIT;
    let status = loop {
        if let Some(status) = child.0.try_wait().expect("wait works") {
            break status;
        }
        assert!(
            Instant::now() < deadline,
            "serve did not stop after its desktop stdin closed"
        );
        std::thread::sleep(Duration::from_millis(5));
    };
    assert!(
        status.success(),
        "a Desktop stdin EOF stop exits cleanly: {status}"
    );

    let mut lines = Vec::new();
    let deadline = Instant::now() + WAIT;
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        assert!(!remaining.is_zero(), "stderr did not close after the stop");
        match stderr.recv_timeout(remaining) {
            Ok(line) => lines.push(line),
            Err(RecvTimeoutError::Disconnected | RecvTimeoutError::Timeout) => break,
        }
    }
    let events = parse(&lines);
    assert_eq!(event(&events, "space.stop")["reason"], "desktop");
}

#[cfg(unix)]
#[test]
fn off_silences_every_diagnostic() {
    let home = tempfile::tempdir().expect("home");
    let served = spawn_serve(home.path(), &[("NEHA_LOG", "off")]).start();
    let (stderr, status) = served.stop();
    assert!(status.success());
    assert!(stderr.is_empty(), "NEHA_LOG=off wrote: {stderr:?}");
}

#[test]
fn a_malformed_log_filter_fails_before_the_home_opens() {
    let root = tempfile::tempdir().expect("root");
    let home = root.path().join("never-created");
    let output = run(
        &home,
        &["serve", "--port", "0"],
        &[("NEHA_LOG", "[span=debug")],
    );

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid NEHA_LOG"), "stderr: {stderr}");
    assert!(
        !home.exists(),
        "the home is not opened before a bad filter fails"
    );
}

#[test]
fn a_missing_browser_client_fails_before_the_home_opens() {
    let home = tempfile::tempdir().expect("home");
    let missing = home.path().join("missing-ui");
    let missing = missing.to_str().expect("a UTF-8 path");
    let output = run(
        home.path(),
        &["serve", "--port", "0", "--ui", missing],
        &[("NEHA_LOG", "info")],
    );

    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.contains("has no index.html"),
        "the original CLI error is kept: {stderr}"
    );
    assert!(!stderr.contains("Neha is listening"), "{stderr}");
}

#[test]
fn diagnostics_reports_a_custom_log_filter_without_its_text() {
    let home = tempfile::tempdir().expect("home");
    let canary = "PRIVATE_FILTER_CANARY";
    let filter = format!("neha::space=info,{canary}=trace");
    let served = spawn_serve(home.path(), &[("NEHA_LOG", &filter)]).start();
    let invite = served
        .stdout_lines
        .iter()
        .find_map(|line| line.strip_prefix("Setup: "))
        .expect("the setup link")
        .to_owned();

    let joined = command(
        home.path(),
        &["join", &invite, "--name", "Ada"],
        &[("NEHA_PASSWORD", "correct horse battery")],
    )
    .output()
    .expect("neha join runs");
    assert!(
        joined.status.success(),
        "join failed: {}",
        String::from_utf8_lossy(&joined.stderr)
    );

    let output = command(home.path(), &["diagnostics", "--json"], &[])
        .output()
        .expect("neha diagnostics runs");
    assert!(
        output.status.success(),
        "diagnostics failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let text = String::from_utf8_lossy(&output.stdout);
    assert!(!text.contains(canary), "a custom filter value was echoed");
    let report: serde_json::Value = serde_json::from_str(&text).expect("one JSON object");
    assert_eq!(report["configuration"]["log"], "custom");
    // The command helper clears NEHA_LOG_FORMAT, so this is the default.
    assert_eq!(report["configuration"]["log_format"], "json");
    assert_eq!(report["counts"]["accounts"], 1);
    // A run's start cursor and usage are part of the report whenever one
    // exists; this Home has no Runs, and the typed JSON path is pinned by the
    // `diagnostics_json_keeps_the_run_fields_the_text_view_does_not_print`
    // unit fixture.
    assert!(
        report["recent_runs"].is_array(),
        "{}",
        report["recent_runs"]
    );
}

#[test]
fn diagnostics_json_keeps_a_recent_runs_start_and_usage() {
    use std::io::{Read as _, Write as _};
    use std::net::TcpListener;

    let run = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let report = serde_json::json!({
        "report": "neha-diagnostics/1",
        "notice": "This report comes from this machine.",
        "build": {
            "version": "2026.12.1",
            "schema_version": 40,
            "protocol_version": 28,
            "os": "linux",
            "arch": "x86_64",
        },
        "runtime": {
            "uptime_seconds": 1,
            "address": "public",
            "storage": "local",
            "workers": false,
            "catalog_refresh_hours": 24,
        },
        "counts": {
            "accounts": 1,
            "bots": 1,
            "chats": 1,
            "computers": {"offline": 0, "online": 0},
            "runs": {"queued": 0, "running": 0, "waiting": 0},
            "approvals_pending": 0,
        },
        "recent_runs": [{
            "run": run,
            "bot": bot,
            "status": "succeeded",
            "queued_seq": "1",
            "started_seq": "2",
            "usage": {
                "uncached_input": 3,
                "cache_read": 4,
                "cache_write": 5,
                "output": 6,
                "reasoning": 7,
            },
        }],
        "configuration": {
            "log": "info",
            "log_format": "json",
            "metrics_enabled": false,
        },
    })
    .to_string();

    let listener = TcpListener::bind("127.0.0.1:0").expect("a diagnostics listener");
    let address = listener.local_addr().expect("a listener address");
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().expect("a diagnostics request");
        let mut request = [0_u8; 4096];
        let _ = stream.read(&mut request);
        let response = format!(
            "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{report}",
            report.len()
        );
        stream
            .write_all(response.as_bytes())
            .expect("the diagnostics answer");
    });

    let directory = tempfile::tempdir().expect("home");
    let credential = directory.path().join("credential.json");
    std::fs::write(
        &credential,
        serde_json::to_vec(&serde_json::json!({
            "version": 1,
            "kind": "host",
            "url": format!("http://{address}"),
            "token": "token",
            "account": {
                "id": neha::id::Id::new(),
                "email": null,
                "display_name": "Ada",
                "is_operator": true,
            },
            "space_id": "space-1",
            "spaces": [{
                "id": "space-1",
                "address": "default",
                "name": "Ada",
                "url": format!("http://{address}"),
                "role": "owner",
            }],
        }))
        .expect("a credential"),
    )
    .expect("the saved credential");

    let output = command(
        directory.path(),
        &["diagnostics", "--json"],
        &[("NEHA_CREDENTIAL", credential.to_str().expect("a path"))],
    )
    .output()
    .expect("neha diagnostics runs");
    server.join().expect("the diagnostics server");
    assert!(
        output.status.success(),
        "diagnostics failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let report: serde_json::Value =
        serde_json::from_slice(&output.stdout).expect("one JSON object");
    assert_eq!(report["recent_runs"][0]["run"], serde_json::json!(run));
    assert_eq!(
        report["recent_runs"][0]["started_seq"],
        serde_json::json!("2")
    );
    assert_eq!(
        report["recent_runs"][0]["usage"]["uncached_input"],
        serde_json::json!(3)
    );
    assert_eq!(
        report["recent_runs"][0]["usage"]["reasoning"],
        serde_json::json!(7)
    );
}
