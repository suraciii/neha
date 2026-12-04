//! Exercises the built CLI against a real Space and a fake Provider.

use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

use axum::Router;
use axum::response::Response;
use axum::routing::{get, post};
use neha::time::Timestamp;

const PASSWORD: &str = "correct horse battery";
/// The value the Vault tests put in `NEHA_VAULT_VALUE`.
const VAULT_VALUE: &str = "deploy-key-4f2c-9a11";
const BIN: &str = env!("CARGO_BIN_EXE_neha");

/// A running `neha serve`, kept alive until it drops.
struct SpaceProcess {
    child: Child,
    lines: mpsc::Receiver<String>,
    output: String,
}

impl SpaceProcess {
    /// Reads this Space's stdout until it prints this line.
    fn expect_line(&mut self, expected: &str) {
        let mut output = std::mem::take(&mut self.output);
        read_until_matching(&self.lines, &mut output, &format!("`{expected}`"), |line| {
            line == expected
        });
        self.output = output;
    }
}

impl Drop for SpaceProcess {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts `neha serve` and waits for its address, and its invitation on a
/// fresh Space.
fn serve(home: &Path) -> (SpaceProcess, String, Option<String>) {
    serve_on(home, 0)
}

/// Starts `neha serve` on one loopback port, so a test can restart a Space at
/// the address its Computers already saved; port 0 picks a free one.
///
/// A Space that printed its address and then died would fail a test's next
/// command with a bare "Connection refused", so its health endpoint is probed
/// before the fixture is handed back. A start that fails is retried; when
/// every attempt fails, the panic carries the Space's own stderr.
fn serve_on(home: &Path, port: u16) -> (SpaceProcess, String, Option<String>) {
    serve_on_with(home, port, None)
}

/// Starts a Space whose `PATH` does not contain `bubblewrap`, to exercise the
/// Hosted Computer's availability check.
fn serve_without_bwrap(home: &Path) -> (SpaceProcess, String, Option<String>) {
    serve_on_with(home, 0, Some(std::ffi::OsStr::new("/nonexistent")))
}

/// Starts `neha serve` and asserts it refuses, without opening the home.
fn refused_serve(environment: &[(&str, &str)]) -> String {
    let directory = tempfile::tempdir().unwrap();
    // A refused start must not open the home: this file would be cleared if it
    // did.
    let marker = directory.path().join("tmp").join("marker");
    std::fs::create_dir_all(marker.parent().unwrap()).unwrap();
    std::fs::write(&marker, b"keep").unwrap();
    let mut command = Command::new(BIN);
    command
        .args(["serve", "--port", "0"])
        .env("NEHA_HOME", directory.path())
        .env("XDG_CONFIG_HOME", directory.path().join("xdg"))
        .env_remove("NEHA_PUBLIC_URL")
        .env_remove("NEHA_DOMAIN")
        .env_remove("NEHA_TRUSTED_PROXIES");
    for (name, value) in environment {
        command.env(name, value);
    }
    let mut child = command
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    let status = loop {
        match child.try_wait().unwrap() {
            Some(status) => break status,
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                panic!("neha serve did not refuse the configuration");
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    };
    let output = child.wait_with_output().unwrap();
    assert!(!status.success());
    assert!(marker.is_file(), "the refused start opened the Space home");
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_listener_beyond_loopback_refuses_to_start_without_a_public_origin() {
    let stderr = refused_serve(&[("NEHA_BIND", "0.0.0.0")]);
    assert!(stderr.contains("TLS proxy"), "unexpected refusal: {stderr}");
}

#[test]
fn a_plain_public_origin_refuses_before_the_home_opens() {
    let stderr = refused_serve(&[
        ("NEHA_BIND", "0.0.0.0"),
        ("NEHA_PUBLIC_URL", "http://space.example.com"),
    ]);
    assert!(stderr.contains("https"), "unexpected refusal: {stderr}");
}

#[test]
fn an_unusable_proxy_list_refuses_before_the_home_opens() {
    let stderr = refused_serve(&[("NEHA_TRUSTED_PROXIES", "not a host")]);
    assert!(
        stderr.contains("NEHA_TRUSTED_PROXIES"),
        "unexpected refusal: {stderr}"
    );
}

/// Runs `neha serve --port 0` on one home and returns its stderr once it
/// refuses, for a home another Space already serves.
fn refused_serve_on(home: &Path) -> String {
    let mut command = Command::new(BIN);
    command
        .args(["serve", "--port", "0"])
        .env("NEHA_HOME", home)
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        .env_remove("NEHA_PUBLIC_URL")
        .env_remove("NEHA_DOMAIN")
        .env_remove("NEHA_TRUSTED_PROXIES")
        .env_remove("NEHA_WORKER_SUPERVISOR_URL")
        .env_remove("NEHA_WORKER_SUPERVISOR_TOKEN")
        .env_remove("NEHA_WORKER_ALWAYS_ON")
        .env_remove("NEHA_WORKER_IDLE_SECONDS")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let mut child = command.spawn().unwrap();

    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match child.try_wait().unwrap() {
            Some(status) => {
                assert!(
                    !status.success(),
                    "a second Space on one home must exit non-zero"
                );
                break;
            }
            None if Instant::now() >= deadline => {
                let _ = child.kill();
                panic!("a second Space on one home did not refuse");
            }
            None => std::thread::sleep(Duration::from_millis(20)),
        }
    }
    let output = child.wait_with_output().unwrap();
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[test]
fn a_second_space_on_one_home_is_refused_and_the_first_keeps_serving() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let (mut server, url, _invite) = serve(&home);
    // Scratch belongs to the Space that serves the home; a refused start must
    // not clear it while finding out the home is taken.
    let sentinel = home.join("tmp").join("serving-scratch");
    std::fs::write(&sentinel, b"keep").unwrap();

    // The second start must stop before it opens the record: its stale replay
    // would otherwise undo writes the first Space has already appended.
    let stderr = refused_serve_on(&home);
    assert!(
        stderr.contains("another Space is already running in this home"),
        "the refusal names the occupied home: {stderr}"
    );
    assert!(
        stderr.contains("the Space cannot start"),
        "the refusal explains the start failed: {stderr}"
    );

    // The running Space's scratch survived the refused start.
    assert!(
        sentinel.is_file(),
        "the refused start cleared the serving Space's tmp"
    );

    // The first Space is still the one serving the home.
    assert!(
        serves_health(&mut server.child, &url),
        "the first Space stopped answering after the refused start"
    );

    // The lock is released when the first Space exits, so the home opens again.
    drop(server);
    let (_restarted, _url, _invite) = serve(&home);
}

/// Records the Supervisor create request for one Hosted Computer.
async fn record_worker_request(
    axum::extract::State(requests): axum::extract::State<Arc<Mutex<Vec<serde_json::Value>>>>,
    headers: axum::http::HeaderMap,
    body: String,
) -> axum::http::StatusCode {
    requests
        .lock()
        .expect("the supervisor probe")
        .push(serde_json::json!({
            "path": "/v1/workers",
            "authorization": headers
                .get("authorization")
                .and_then(|value| value.to_str().ok()),
            "body": serde_json::from_str::<serde_json::Value>(&body)
                .unwrap_or(serde_json::Value::Null),
        }));
    axum::http::StatusCode::OK
}

/// Starts a fake Supervisor that records every worker create request.
async fn fake_supervisor() -> (
    String,
    Arc<Mutex<Vec<serde_json::Value>>>,
    tokio::task::JoinHandle<()>,
) {
    let requests = Arc::new(Mutex::new(Vec::new()));
    let app = Router::new()
        .route("/v1/workers", post(record_worker_request))
        .with_state(Arc::clone(&requests));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0")
        .await
        .expect("the fake Supervisor listens");
    let url = format!("http://{}", listener.local_addr().unwrap());
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (url, requests, task)
}

/// A Space started from the CLI must use the Supervisor its deployment names.
#[tokio::test(flavor = "multi_thread")]
async fn a_hosted_computer_asks_the_configured_supervisor() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (supervisor_url, requests, supervisor_task) = fake_supervisor().await;
    let (server, _url, invite) = serve_with_environment(
        &home,
        &[
            ("NEHA_WORKER_SUPERVISOR_URL", supervisor_url.as_str()),
            ("NEHA_WORKER_SUPERVISOR_TOKEN", "test-supervisor-token"),
        ],
    );
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &["computer", "create", "--name", "Build Box"],
    );

    let deadline = Instant::now() + Duration::from_secs(15);
    loop {
        if !requests.lock().expect("the supervisor probe").is_empty() {
            break;
        }
        if Instant::now() >= deadline {
            panic!("the Space never asked the Supervisor named by its environment");
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }

    let request = requests.lock().expect("the supervisor probe").remove(0);
    assert_eq!(request["path"], "/v1/workers");
    assert_eq!(request["authorization"], "Bearer test-supervisor-token");
    assert!(
        request["body"]["computer"].is_string(),
        "the create request names no Computer: {request}"
    );
    drop(server);
    supervisor_task.abort();
}

/// Starts `neha serve` with one loopback port and extra environment.
fn serve_with_environment(
    home: &Path,
    environment: &[(&str, &str)],
) -> (SpaceProcess, String, Option<String>) {
    serve_on_with_environment(home, 0, None, environment)
}

/// Starts `neha serve` on one loopback port with an optional `PATH` override.
fn serve_on_with(
    home: &Path,
    port: u16,
    path: Option<&std::ffi::OsStr>,
) -> (SpaceProcess, String, Option<String>) {
    serve_on_with_environment(home, port, path, &[])
}

fn serve_on_with_environment(
    home: &Path,
    port: u16,
    path: Option<&std::ffi::OsStr>,
    environment: &[(&str, &str)],
) -> (SpaceProcess, String, Option<String>) {
    let mut failures = String::new();
    for attempt in 1..=3 {
        match serve_once(home, port, path, environment) {
            Ok(space) => return space,
            Err(error) => {
                eprintln!("neha serve failed on start {attempt}:\n{error}");
                failures.push_str(&format!("start {attempt}:\n{error}\n"));
            }
        }
    }

    panic!("neha serve did not start after 3 attempts:\n{failures}");
}

/// Returns the loopback port a Space URL names.
fn space_port(url: &str) -> u16 {
    url.rsplit(':')
        .next()
        .and_then(|port| port.parse().ok())
        .unwrap_or_else(|| panic!("the Space URL has no port: {url}"))
}

/// Starts one `neha serve` and waits until it answers on its own address.
fn serve_once(
    home: &Path,
    port: u16,
    path: Option<&std::ffi::OsStr>,
    environment: &[(&str, &str)],
) -> Result<(SpaceProcess, String, Option<String>), String> {
    let mut command = Command::new(BIN);
    command
        .args(["serve", "--port", &port.to_string()])
        .env("NEHA_HOME", home)
        // The Space writes its one-use pairing ticket into the per-user
        // configuration directory; keep that inside the fixture.
        .env("XDG_CONFIG_HOME", home.join("xdg"))
        // A fixture's worker mode is the test's choice, not the host's.
        .env_remove("NEHA_WORKER_SUPERVISOR_URL")
        .env_remove("NEHA_WORKER_SUPERVISOR_TOKEN")
        .env_remove("NEHA_WORKER_ALWAYS_ON")
        .env_remove("NEHA_WORKER_IDLE_SECONDS")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in environment {
        command.env(name, value);
    }
    // Keep the Space from finding the fixture's bubblewrap when a test asks
    // for a machine that cannot provide Hosted.
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let mut child = command
        .spawn()
        .map_err(|error| format!("cannot run neha serve: {error}"))?;
    let received = line_reader(child.stdout.take().unwrap());
    // The Space's stderr is kept, so a start that fails can report why.
    let errors = Arc::new(Mutex::new(Vec::new()));
    {
        let stderr = child.stderr.take().unwrap();
        let errors = Arc::clone(&errors);
        std::thread::spawn(move || {
            for line in BufReader::new(stderr).lines().map_while(Result::ok) {
                errors.lock().expect("the stderr buffer").push(line);
            }
        });
    }

    let mut url = None;
    let mut invite = None;
    let mut output = String::new();
    while url.is_none() || invite.is_none() {
        let line = match received.recv_timeout(Duration::from_secs(10)) {
            Ok(line) => line,
            Err(error) => {
                return Err(serve_failure(
                    &mut child,
                    &errors,
                    format!("it did not print its address and invitation: {error}"),
                ));
            }
        };
        output.push_str(&line);
        output.push('\n');
        if let Some(address) = line.strip_prefix("Neha is listening on ") {
            url = Some(address.to_owned());
        }
        if let Some(link) = line.strip_prefix("Invite: ") {
            invite = Some(link.to_owned());
        }
        if url.is_some() && invite.is_none() {
            // A Space that already has its Admin prints no invitation.
            match received.recv_timeout(Duration::from_millis(300)) {
                Ok(next) if next.starts_with("Invite: ") => {
                    invite = Some(next.trim_start_matches("Invite: ").to_owned());
                }
                Ok(next) => {
                    output.push_str(&next);
                    output.push('\n');
                    break;
                }
                Err(_) => break,
            }
        }
    }
    let url = url.expect("the address was read");

    // A Space that printed its address may still die before it serves; prove
    // the port answers before a test's first command can race it.
    if !serves_health(&mut child, &url) {
        return Err(serve_failure(
            &mut child,
            &errors,
            format!("it did not answer /healthz on {url}"),
        ));
    }

    Ok((
        SpaceProcess {
            child,
            lines: received,
            output,
        },
        url,
        invite,
    ))
}

/// Sends `GET /healthz` to one advertised address until it answers.
///
/// The probe is a bounded blocking socket, so it proves the port accepts a
/// connection before a test's first command needs it. It gives up when the
/// Space exits or the attempts run out.
fn serves_health(child: &mut Child, url: &str) -> bool {
    use std::io::{Read as _, Write as _};

    let address = url.strip_prefix("http://").unwrap_or(url);
    let request = format!("GET /healthz HTTP/1.1\r\nHost: {address}\r\nConnection: close\r\n\r\n");
    for _ in 0..50 {
        if child.try_wait().is_ok_and(|status| status.is_some()) {
            return false;
        }
        if std::net::TcpStream::connect(address).is_ok_and(|mut stream| {
            if stream.write_all(request.as_bytes()).is_err() {
                return false;
            }
            let _ = stream.set_read_timeout(Some(Duration::from_millis(200)));
            let mut response = String::new();
            stream
                .read_to_string(&mut response)
                .is_ok_and(|_| response.starts_with("HTTP/1.1 200"))
        }) {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }

    false
}

/// Kills one failed Space and explains why it failed, with its stderr.
fn serve_failure(
    child: &mut Child,
    errors: &Mutex<Vec<String>>,
    reason: impl std::fmt::Display,
) -> String {
    let exited = child
        .try_wait()
        .ok()
        .flatten()
        .map(|status| format!(" (it exited: {status})"))
        .unwrap_or_default();
    let _ = child.kill();
    let _ = child.wait();
    let stderr = errors.lock().expect("the stderr buffer").join("\n");
    if stderr.is_empty() {
        format!("{reason}{exited}")
    } else {
        format!("{reason}{exited}\nstderr:\n{stderr}")
    }
}

fn cli(home: &Path, credential: &Path, arguments: &[&str]) -> Output {
    cli_in(None, home, credential, arguments)
}

/// The environment every CLI command in these tests runs with.
fn cli_command(home: &Path, credential: &Path) -> Command {
    let mut command = Command::new(BIN);
    command
        .env("NEHA_HOME", home)
        .env("NEHA_CREDENTIAL", credential)
        .env("NEHA_PROVIDER_KEY", "sk-test")
        .env("NEHA_PASSWORD", PASSWORD);

    command
}

/// Runs the CLI, optionally from another directory than this test's.
fn cli_in(directory: Option<&Path>, home: &Path, credential: &Path, arguments: &[&str]) -> Output {
    let mut command = cli_command(home, credential);
    command.args(arguments);
    if let Some(directory) = directory {
        command.current_dir(directory);
    }

    command.output().expect("neha runs")
}

/// Runs the CLI with a Vault value in its environment, as a script supplies
/// one.
fn cli_with_vault_value(home: &Path, credential: &Path, value: &str, arguments: &[&str]) -> Output {
    let mut command = cli_command(home, credential);
    command.args(arguments).env("NEHA_VAULT_VALUE", value);

    command.output().expect("neha runs")
}

/// Runs a Vault command with a value in the environment and returns its stdout.
fn run_with_vault_value(home: &Path, credential: &Path, value: &str, arguments: &[&str]) -> String {
    let output = cli_with_vault_value(home, credential, value, arguments);
    assert!(
        output.status.success(),
        "`neha {}` failed:\nstdout: {}\nstderr: {}",
        arguments.join(" "),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn run(home: &Path, credential: &Path, arguments: &[&str]) -> String {
    let output = cli(home, credential, arguments);
    assert!(
        output.status.success(),
        "`neha {}` failed:\nstdout: {}\nstderr: {}",
        arguments.join(" "),
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );

    String::from_utf8_lossy(&output.stdout).into_owned()
}

/// Reads a piped stream line by line on its own thread, and hands the lines
/// over until the receiving end goes away.
fn line_reader(stream: impl std::io::Read + Send + 'static) -> mpsc::Receiver<String> {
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

/// Starts the CLI in the background and returns readers of its stdout and
/// stderr.
fn spawn_cli(
    home: &Path,
    credential: &Path,
    arguments: &[&str],
) -> (Child, mpsc::Receiver<String>, mpsc::Receiver<String>) {
    let mut child = cli_command(home, credential)
        .args(arguments)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("neha runs");
    let stdout = line_reader(child.stdout.take().unwrap());
    let stderr = line_reader(child.stderr.take().unwrap());

    (child, stdout, stderr)
}

/// Reads a background CLI's stdout until it prints this line, appending to
/// `output`.
fn read_until(lines: &mpsc::Receiver<String>, output: &mut String, expected: &str) {
    read_until_matching(lines, output, &format!("`{expected}`"), |line| {
        line == expected
    });
}

/// Reads a background CLI's stdout until a line satisfies `matches`, appends
/// every line it read to `output`, and returns the matching line.
fn read_until_matching(
    lines: &mpsc::Receiver<String>,
    output: &mut String,
    describe: &str,
    matches: impl Fn(&str) -> bool,
) -> String {
    loop {
        let line = lines
            .recv_timeout(Duration::from_secs(10))
            .unwrap_or_else(|_| panic!("the CLI did not print {describe}:\n{output}"));
        output.push_str(&line);
        output.push('\n');
        if matches(&line) {
            return line;
        }
    }
}

/// Returns the first word of a field a command printed.
fn first_word(field: &str) -> String {
    field
        .split_whitespace()
        .next()
        .unwrap_or_default()
        .to_owned()
}

/// Returns the File id under the Bot Message whose text is `text`.
fn bot_file_id(read: &str, text: &str) -> String {
    let lines: Vec<&str> = read.lines().collect();
    let position = lines
        .iter()
        .position(|line| line.contains("Bot:") && line.contains(text))
        .unwrap_or_else(|| panic!("no Bot Message says {text:?}:\n{read}"));
    lines[position + 1]
        .trim()
        .strip_prefix("file ")
        .unwrap_or_else(|| panic!("the Message after {text:?} names no File:\n{read}"))
        .to_owned()
}

/// Waits for a background CLI and returns whether it succeeded and all stdout.
fn finish(mut child: Child, lines: mpsc::Receiver<String>, output: String) -> (bool, String) {
    let status = child.wait().expect("neha exits");
    let mut output = output;
    while let Ok(line) = lines.recv_timeout(Duration::from_secs(10)) {
        output.push_str(&line);
        output.push('\n');
    }

    (status.success(), output)
}

fn field(output: &str, prefix: &str) -> String {
    output
        .lines()
        .find_map(|line| line.trim().strip_prefix(prefix))
        .unwrap_or_else(|| panic!("`{output}` has no line starting with `{prefix}`"))
        .trim()
        .to_owned()
}

async fn fake_provider() -> (String, tokio::task::JoinHandle<()>) {
    let body = concat!(
        "data: {\"choices\":[{\"delta\":{\"content\":\"Hello from fake\"}}]}\n\n",
        "data: {\"choices\":[{\"delta\":{}}],\"usage\":{\"prompt_tokens\":5,\"completion_tokens\":3}}\n\n",
        "data: [DONE]\n\n",
    );
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || async move {
            Response::builder()
                .header("content-type", "text/event-stream")
                .body(axum::body::Body::from(body))
                .unwrap()
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}/v1"), task)
}

/// A Space that serves one File's bytes and names it in no header.
async fn unnamed_file_server(bytes: &'static [u8]) -> (String, tokio::task::JoinHandle<()>) {
    let app = Router::new().route("/api/files/{file}", get(move || async move { bytes }));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (format!("http://{addr}"), task)
}

#[derive(Clone, Debug)]
enum ScriptedReply {
    Text(String),
    /// Answers once the test releases it, so a run can be held open.
    Hold(String),
    Tool {
        name: String,
        arguments: serde_json::Value,
    },
    /// One assistant message with several tool calls, in order.
    Tools(Vec<(String, serde_json::Value)>),
    Fail,
    /// Refuses the next request as larger than the Model's context, so the run
    /// compacts the Chat and retries.
    TooLarge,
}

/// The SSE body that answers a request with one text.
fn text_body(text: &str) -> String {
    format!(
        "data: {{\"choices\":[{{\"delta\":{{\"content\":{}}}}}]}}\n\ndata: [DONE]\n\n",
        serde_json::to_string(text).unwrap()
    )
}

/// The SSE body that answers a request with several tool calls in one step.
fn tool_body(index: usize, calls: &[(String, serde_json::Value)]) -> String {
    let mut body = String::new();
    for (position, (name, arguments)) in calls.iter().enumerate() {
        let chunk = serde_json::json!({"choices":[{"delta":{"tool_calls":[{
            "index": position,
            "id": format!("call-{index}-{position}"),
            "type": "function",
            "function": {
                "name": name,
                "arguments": serde_json::to_string(arguments).unwrap(),
            }
        }]}}]});
        body.push_str(&format!("data: {chunk}\n\n"));
    }
    body.push_str("data: [DONE]\n\n");
    body
}

/// Lets each held reply finish when the test releases it.
#[derive(Clone)]
struct Gate(Arc<tokio::sync::Semaphore>);

impl Gate {
    fn new() -> Self {
        Self(Arc::new(tokio::sync::Semaphore::new(0)))
    }

    /// Lets one held reply finish.
    fn release(&self) {
        self.0.add_permits(1);
    }

    async fn wait(&self) {
        // Spend the permit: one release lets one held reply finish.
        if let Ok(permit) = self.0.acquire().await {
            permit.forget();
        }
    }
}

/// The replies a fake Provider gives, one per request in the order queued.
#[derive(Clone)]
struct Script {
    replies: tokio::sync::mpsc::UnboundedSender<ScriptedReply>,
    gate: Gate,
    requests: std::sync::Arc<std::sync::atomic::AtomicUsize>,
}

impl Script {
    fn push(&self, reply: ScriptedReply) {
        self.replies
            .send(reply)
            .expect("the fake Provider is still running");
    }

    /// Answers the next request with this text.
    fn say(&self, text: &str) {
        self.push(ScriptedReply::Text(text.to_owned()));
    }

    /// Answers the next request with one tool call.
    fn call(&self, name: &str, arguments: serde_json::Value) {
        self.push(ScriptedReply::Tool {
            name: name.to_owned(),
            arguments,
        });
    }

    /// Answers the next request with several tool calls in one step.
    fn calls(&self, calls: &[(&str, serde_json::Value)]) {
        self.push(ScriptedReply::Tools(
            calls
                .iter()
                .map(|(name, arguments)| ((*name).to_owned(), arguments.clone()))
                .collect(),
        ));
    }

    /// Refuses the next request, so its run fails.
    fn fail(&self) {
        self.push(ScriptedReply::Fail);
    }

    /// Refuses the next request as larger than the Model's context.
    fn too_large(&self) {
        self.push(ScriptedReply::TooLarge);
    }

    /// Answers the next request with this text, once the test releases it.
    fn hold(&self, text: &str) {
        self.push(ScriptedReply::Hold(text.to_owned()));
    }

    /// Lets the oldest held reply finish.
    fn release(&self) {
        self.gate.release();
    }

    /// How many requests the fake Provider has received.
    fn requests(&self) -> usize {
        self.requests.load(std::sync::atomic::Ordering::SeqCst)
    }
}

async fn scripted_provider() -> (String, Script, tokio::task::JoinHandle<()>) {
    use std::sync::atomic::{AtomicUsize, Ordering};

    let (replies, queued) = tokio::sync::mpsc::unbounded_channel::<ScriptedReply>();
    let queued = Arc::new(tokio::sync::Mutex::new(queued));
    let requests = Arc::new(AtomicUsize::new(0));
    let script_requests = Arc::clone(&requests);
    let gate = Gate::new();
    let script_gate = gate.clone();
    let app = Router::new().route(
        "/v1/chat/completions",
        post(move || {
            let queued = Arc::clone(&queued);
            let requests = Arc::clone(&requests);
            let gate = gate.clone();
            async move {
                let index = requests.fetch_add(1, Ordering::SeqCst);
                let reply =
                    tokio::time::timeout(Duration::from_secs(10), queued.lock().await.recv())
                        .await
                        .expect("the fake Provider got more requests than the script answers")
                        .expect("the script is closed");
                let body = match reply {
                    ScriptedReply::Text(text) => text_body(&text),
                    ScriptedReply::Hold(text) => {
                        gate.wait().await;
                        text_body(&text)
                    }
                    ScriptedReply::Fail => {
                        // A rejected request is not retried, so the run fails once.
                        return Response::builder()
                            .status(400)
                            .body(axum::body::Body::from("the fake Provider refused"))
                            .unwrap();
                    }
                    ScriptedReply::TooLarge => {
                        // The model client reads a 413 as "the input is too
                        // large", which makes the run compact and retry.
                        return Response::builder()
                            .status(413)
                            .header("content-type", "application/json")
                            .body(axum::body::Body::from(
                                "{\"error\":\"context length exceeded\"}",
                            ))
                            .unwrap();
                    }
                    ScriptedReply::Tool { name, arguments } => {
                        tool_body(index, &[(name, arguments)])
                    }
                    ScriptedReply::Tools(calls) => tool_body(index, &calls),
                };
                Response::builder()
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from(body))
                    .unwrap()
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });

    (
        format!("http://{addr}/v1"),
        Script {
            replies,
            gate: script_gate,
            requests: script_requests,
        },
        task,
    )
}

/// Serves a model list for one Provider's discovery, as its endpoint would.
fn models_endpoint(models: &'static str) -> (String, std::thread::JoinHandle<()>) {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    let body = format!(r#"{{"data":{models}}}"#);
    let handle = std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else {
                break;
            };
            let mut request = [0_u8; 8192];
            let _ = std::io::Read::read(&mut stream, &mut request);
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let _ = std::io::Write::write_all(&mut stream, response.as_bytes());
        }
    });
    (format!("http://{addr}/v1"), handle)
}

/// Runs a Local-Computer test only where this machine can fence a Bot.
///
/// `NEHA_TEST_BWRAP` is the gate, as for the runtime's own fence tests. Once
/// it is set, a sandbox that cannot start makes the test fail with
/// bubblewrap's own error: CI promises the real path, so a broken sandbox
/// must be red instead of silently skipped.
fn local_computer_ready() -> bool {
    if std::env::var_os("NEHA_TEST_BWRAP").is_none() {
        eprintln!("skipping the Local-Computer test: NEHA_TEST_BWRAP is not set");
        return false;
    }
    let probe = tempfile::tempdir().unwrap();
    if let Err(error) = neha_computer::LocalRuntime::machine(probe.path().join("probe")) {
        panic!("NEHA_TEST_BWRAP is set but bubblewrap cannot start a sandbox: {error}");
    }

    true
}

/// Waits up to ten seconds for a state the real processes reach on their own.
///
/// The wait is bounded and re-checks the condition; it never opens a window a
/// later assertion depends on.
fn wait_until(what: &str, mut ready: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !ready() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(50));
    }
}

/// Waits for `computer list` to show one Local Computer online, and returns
/// the listing that showed it.
fn wait_for_computer_online(home: &Path, credential: &Path, computer: &str) -> String {
    let mut listing = String::new();
    wait_until("the Computer to come online", || {
        listing = run(home, credential, &["computer", "list"]);
        listing.lines().any(|line| {
            line.starts_with(&format!("{computer}  "))
                && line.contains("  local  ")
                && line.contains("  online  ")
        })
    });

    listing
}

/// Waits for `computer list` to show one Local Computer offline.
fn wait_for_computer_offline(home: &Path, credential: &Path, computer: &str) {
    wait_until("the Computer to go offline", || {
        run(home, credential, &["computer", "list"])
            .lines()
            .any(|line| {
                line.starts_with(&format!("{computer}  "))
                    && line.contains("  local  ")
                    && line.contains("  offline  ")
            })
    });
}

/// The machine-side environment one `neha computer` command resolves its
/// defaults from: the Space home (the pairing ticket lives there), the machine
/// user's home (the default Workspace root lives there), and the configuration
/// directory.
struct MachineEnv {
    space_home: PathBuf,
    user_home: PathBuf,
    computer_home: PathBuf,
}

impl MachineEnv {
    /// A machine whose directories all live under `machine`.
    fn under(space_home: &Path, machine: &Path) -> Self {
        Self {
            space_home: space_home.to_path_buf(),
            user_home: machine.join("user"),
            computer_home: machine.join("config"),
        }
    }

    /// The default Workspace root this machine resolves to.
    fn workspace_root(&self) -> PathBuf {
        self.user_home.join(".neha").join("workspaces")
    }

    /// The pairing this machine saved.
    fn config_path(&self) -> PathBuf {
        self.computer_home.join("computer.json")
    }

    /// Adds this machine's directories to a command.
    fn apply(&self, command: &mut Command) {
        command
            .env("NEHA_HOME", &self.space_home)
            .env("HOME", &self.user_home)
            .env("NEHA_COMPUTER_HOME", &self.computer_home)
            // The Space and this machine are the same machine, so they share
            // one configuration tree; pairing finds the Space's ticket there.
            .env("XDG_CONFIG_HOME", self.space_home.join("xdg"));
    }
}

/// Runs one machine-side `neha computer` command for a machine, and returns
/// both of its streams.
fn computer_command(machine: &MachineEnv, credential: &Path, arguments: &[&str]) -> Output {
    let mut command = Command::new(BIN);
    command.args(arguments).env("NEHA_CREDENTIAL", credential);
    machine.apply(&mut command);
    command.output().expect("neha computer runs")
}

/// Returns every pairing ticket a Space wrote under its configuration tree.
///
/// The fixture gives `neha serve` an `XDG_CONFIG_HOME` under the Space's home,
/// and the Space writes `$XDG_CONFIG_HOME/neha/spaces/<space-key>/local-computer.ticket`.
fn space_tickets(space_home: &Path) -> Vec<PathBuf> {
    let spaces = space_home.join("xdg").join("neha").join("spaces");
    let Ok(entries) = std::fs::read_dir(spaces) else {
        return Vec::new();
    };
    let mut tickets: Vec<PathBuf> = entries
        .flatten()
        .map(|entry| entry.path().join("local-computer.ticket"))
        .filter(|path| path.is_file())
        .collect();
    tickets.sort();
    tickets
}

/// Returns the one pairing ticket waiting for this Space.
fn ticket_path(space_home: &Path) -> PathBuf {
    let tickets = space_tickets(space_home);
    assert_eq!(
        tickets.len(),
        1,
        "the Space must write exactly one pairing ticket: {tickets:?}"
    );
    tickets.into_iter().next().expect("the ticket was counted")
}

/// A machine-side `neha computer pair` or `neha computer run`, killed on drop.
struct ComputerDaemon {
    child: Option<Child>,
    lines: mpsc::Receiver<String>,
    output: String,
}

impl ComputerDaemon {
    /// Starts a machine-side command for one machine.
    fn spawn(machine: &MachineEnv, credential: &Path, arguments: &[&str]) -> Self {
        let mut command = Command::new(BIN);
        command
            .args(arguments)
            .env("NEHA_CREDENTIAL", credential)
            .stdout(Stdio::piped());
        machine.apply(&mut command);
        let mut child = command.spawn().expect("neha computer starts");
        let lines = line_reader(child.stdout.take().unwrap());

        Self {
            child: Some(child),
            lines,
            output: String::new(),
        }
    }

    /// Reads this daemon's stdout until it prints this line.
    fn expect_line(&mut self, expected: &str) {
        let mut output = std::mem::take(&mut self.output);
        read_until_matching(&self.lines, &mut output, &format!("`{expected}`"), |line| {
            line == expected
        });
        self.output = output;
    }

    /// Stops the daemon and waits for it to go.
    fn kill(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

impl Drop for ComputerDaemon {
    fn drop(&mut self) {
        self.kill();
    }
}

/// Starts a Space with an Admin and, when asked, a Provider, then restarts it
/// on the same port.
///
/// Only a Space that already has an Admin writes the zero-code pairing ticket,
/// so the restart is what a User does after signing in; keeping the address is
/// what lets the saved CLI credential keep working.
fn space_with_admin(directory: &Path, provider: Option<&str>) -> (SpaceProcess, String) {
    let home = directory.join("home");
    let credential = directory.join("session").join("credential.json");
    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    if let Some(provider) = provider {
        run(
            &home,
            &credential,
            &[
                "provider",
                "add",
                "--base-url",
                provider,
                "--model",
                "test-model",
            ],
        );
    }

    let port = space_port(&url);
    drop(server);
    let (mut server, restarted_url, _invite) = serve_on(&home, port);
    assert_eq!(
        restarted_url, url,
        "the Space restarts on the address its Computers save"
    );
    let tickets = space_tickets(&home);
    assert_eq!(
        tickets.len(),
        1,
        "a Space with an Admin writes one zero-code pairing ticket: {tickets:?}"
    );
    server.expect_line("Pair this PC: neha computer pair");

    (server, url)
}

/// One Local Computer paired into a Space, with its daemon running.
struct PairedComputer {
    daemon: ComputerDaemon,
    machine: MachineEnv,
    computer: String,
    /// The default Workspace root this machine resolves to.
    workspace: PathBuf,
    /// What `computer pair` printed.
    paired: String,
    /// The `computer list` line that showed it online.
    listed: String,
}

/// Pairs one more machine into a running Space and starts its daemon.
///
/// The first pairing consumes the ticket file `neha serve` wrote; a later
/// machine asks the Space for its own ticket through the signed-in CLI.
fn pair_computer(home: &Path, credential: &Path, url: &str, machine: &Path) -> PairedComputer {
    pair_computer_to(home, credential, url, machine, None)
}

/// Like [`pair_computer`], with an explicit Workspace root when one is given.
///
/// `None` leaves the root at the machine's default (`$HOME/.neha/workspaces`);
/// `Some` proves `--workspace` overrides it.
fn pair_computer_to(
    home: &Path,
    credential: &Path,
    url: &str,
    machine: &Path,
    workspace: Option<&Path>,
) -> PairedComputer {
    let machine = MachineEnv::under(home, machine);
    // The CLI scans the configuration tree for the ticket the Space wrote, so
    // the first machine spends it; a later machine finds none and asks the
    // Space for one through its signed-in CLI.
    let mut arguments = vec!["computer", "pair", "--yes", "--space", url];
    if let Some(workspace) = workspace {
        arguments.push("--workspace");
        arguments.push(workspace.to_str().unwrap());
    }
    let output = computer_command(&machine, credential, &arguments);
    assert!(
        output.status.success(),
        "`neha computer pair --yes` failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    let paired = String::from_utf8_lossy(&output.stdout).into_owned();
    let computer = first_word(&field(&paired, "Paired Computer "));
    let workspace = std::fs::canonicalize(workspace.unwrap_or(&machine.workspace_root()))
        .expect("pairing created the Workspace root");

    // Pairing only saves the configuration; serving the Space is its own
    // command, exactly as a User starts it.
    let mut daemon = ComputerDaemon::spawn(&machine, credential, &["computer", "run"]);
    daemon.expect_line(&format!("Computer {computer} is running for {url}."));
    daemon.expect_line(&format!("Workspace root: {}", workspace.display()));
    let listed = wait_for_computer_online(home, credential, &computer);

    PairedComputer {
        daemon,
        machine,
        computer,
        workspace,
        paired,
        listed,
    }
}

/// A Space with a paired Local Computer, its running daemon, and one Bot on it.
///
/// The daemon is declared first so it is stopped before the Space it serves:
/// dropping the Space under a connected daemon would print a channel failure.
struct LocalComputer {
    daemon: ComputerDaemon,
    /// The Space the Computer is paired to; dropping it stops the Space.
    server: Option<SpaceProcess>,
    home: PathBuf,
    credential: PathBuf,
    machine: MachineEnv,
    /// The machine's Workspace root, resolved as the daemon resolved it.
    workspace: PathBuf,
    url: String,
    /// What pairing and the first commands printed.
    paired: String,
    listed: String,
    created: String,
    computer: String,
    bot: String,
    chat: String,
    /// Holds the fixture's scratch directory until the processes are gone.
    directory: tempfile::TempDir,
}

impl LocalComputer {
    /// Returns the fixture's scratch directory.
    fn path(&self) -> &Path {
        self.directory.path()
    }

    /// Stops the Space and starts it again on the same address, without
    /// waiting for the Computer to reconnect.
    fn restart_space_only(&mut self) {
        let port = space_port(&self.url);
        drop(self.server.take());
        let (server, url, _invite) = serve_on(&self.home, port);
        assert_eq!(url, self.url, "the Space restarts on its own address");
        self.server = Some(server);
    }

    /// Stops the Space and starts it again on the same address.
    ///
    /// The daemon reconnects by itself, as it does for a User restarting
    /// `neha serve`; the saved CLI session keeps working because the address
    /// does not change.
    fn restart_space(&mut self) {
        let port = space_port(&self.url);
        drop(self.server.take());
        let (server, url, _invite) = serve_on(&self.home, port);
        assert_eq!(url, self.url, "the Space restarts on its own address");
        self.server = Some(server);
        wait_for_computer_online(&self.home, &self.credential, &self.computer);
    }
}

/// Quotes one argument for the shell line `script` runs.
fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
}

/// One interactive `neha` command on a pseudo-terminal.
///
/// The approval card is only printed when stdin is a terminal; `script(1)`
/// gives the child a pty and forwards a test's answer to it, so a test reads
/// the real card and answers it exactly as a User does.
struct TtyCli {
    child: Option<Child>,
    stdin: Option<std::process::ChildStdin>,
    lines: mpsc::Receiver<String>,
    errors: mpsc::Receiver<String>,
    output: String,
}

/// Returns whether this machine can give a command a pseudo-terminal.
fn tty_available() -> bool {
    Command::new("script")
        .arg("--version")
        .output()
        .is_ok_and(|output| output.status.success())
}

impl TtyCli {
    /// Starts one CLI command on a pseudo-terminal.
    fn spawn(home: &Path, credential: &Path, arguments: &[&str]) -> Self {
        let line = std::iter::once(BIN.to_owned())
            .chain(arguments.iter().map(|argument| shell_quote(argument)))
            .collect::<Vec<_>>()
            .join(" ");
        let mut child = Command::new("script")
            .args(["-qec", &line, "/dev/null"])
            .env("NEHA_HOME", home)
            .env("NEHA_CREDENTIAL", credential)
            .env("NEHA_PROVIDER_KEY", "sk-test")
            .env("NEHA_PASSWORD", PASSWORD)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("script runs");
        let lines = line_reader(child.stdout.take().unwrap());
        let errors = line_reader(child.stderr.take().unwrap());
        let stdin = child.stdin.take();

        Self {
            child: Some(child),
            stdin,
            lines,
            errors,
            output: String::new(),
        }
    }

    /// Reads the terminal until a line contains `needle`, and returns that line.
    fn expect_containing(&mut self, needle: &str) -> String {
        let mut output = std::mem::take(&mut self.output);
        let line = read_until_matching(
            &self.lines,
            &mut output,
            &format!("a line containing `{needle}`"),
            |line| line.contains(needle),
        );
        self.output = output;

        line
    }

    /// Answers the card with one line of input.
    fn answer(&mut self, answer: &str) {
        use std::io::Write as _;
        let stdin = self.stdin.as_mut().expect("the terminal is open");
        writeln!(stdin, "{answer}").expect("the terminal takes the answer");
        stdin.flush().expect("the terminal takes the answer");
    }

    /// Waits for the command to end, and returns its success and all output.
    fn finish(mut self) -> (bool, String) {
        // Closing the input does not end the command; the child exits on its
        // own after its final line, and `script` follows it.
        drop(self.stdin.take());
        let mut output = std::mem::take(&mut self.output);
        while let Ok(line) = self.lines.recv_timeout(Duration::from_secs(10)) {
            output.push_str(&line);
            output.push('\n');
        }
        let status = self.child.take().expect("the terminal runs").wait();
        while let Ok(line) = self.errors.recv_timeout(Duration::from_millis(50)) {
            output.push_str(&line);
            output.push('\n');
        }

        (status.is_ok_and(|status| status.success()), output)
    }
}

impl Drop for TtyCli {
    fn drop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

/// Waits until `run show` reports one run in `status`, and returns that view.
fn wait_for_run_status(home: &Path, credential: &Path, run_id: &str, status: &str) -> String {
    let mut shown = String::new();
    wait_until("the run to change status", || {
        shown = run(home, credential, &["run", "show", run_id]);
        shown
            .lines()
            .any(|line| line == format!("Run {run_id}: {status}"))
    });

    shown
}

/// Returns the run and approval ids a non-TTY `chat send` left waiting.
fn waiting_run(sent: &str) -> (String, String) {
    let advice = sent
        .lines()
        .find(|line| line.starts_with("run ") && line.contains("is waiting for approval"))
        .unwrap_or_else(|| panic!("`chat send` must report the waiting run:\n{sent}"));
    let run_id = advice
        .split_whitespace()
        .nth(1)
        .expect("the waiting line names the run")
        .to_owned();
    let approval = advice
        .split_once("is waiting for approval ")
        .expect("the waiting line names the approval")
        .1
        .split(|character: char| character == ';' || character.is_whitespace())
        .next()
        .expect("the waiting line names the approval")
        .to_owned();

    (run_id, approval)
}

/// Returns the run and Question ids a non-TTY `chat send` left waiting.
fn waiting_question(sent: &str) -> (String, String) {
    let advice = sent
        .lines()
        .find(|line| line.starts_with("run ") && line.contains("is waiting for question"))
        .unwrap_or_else(|| panic!("`chat send` must report the waiting Question:\n{sent}"));
    let run_id = advice
        .split_whitespace()
        .nth(1)
        .expect("the waiting line names the run")
        .to_owned();
    let question = advice
        .split_once("is waiting for question ")
        .expect("the waiting line names the Question")
        .1
        .split(|character: char| character == ';' || character.is_whitespace())
        .next()
        .expect("the waiting line names the Question")
        .to_owned();

    (run_id, question)
}

/// Returns the run and credential request ids a non-TTY `chat send` left
/// waiting.
fn waiting_credential(sent: &str) -> (String, String) {
    let advice = sent
        .lines()
        .find(|line| line.starts_with("run ") && line.contains("is waiting for credential request"))
        .unwrap_or_else(|| {
            panic!("`chat send` must report the waiting credential request:\n{sent}")
        });
    let run_id = advice
        .split_whitespace()
        .nth(1)
        .expect("the waiting line names the run")
        .to_owned();
    let request = advice
        .split_once("is waiting for credential request ")
        .expect("the waiting line names the credential request")
        .1
        .split(|character: char| character == ';' || character.is_whitespace())
        .next()
        .expect("the waiting line names the credential request")
        .to_owned();

    (run_id, request)
}

/// Answers the first-use approval a Bot on a Local Computer asks for.
///
/// The first Computer action of a Bot on a Local Computer always asks, whatever
/// rules exist, so the fixture spends it on a harmless command: tests that use
/// [`local_computer`] then act as a User who has already approved the first use.
fn approve_first_use(home: &Path, credential: &Path, chat: &str, script: &Script) {
    script.call("shell", serde_json::json!({"command": "printf first-use"}));
    script.say("The first use is approved.");
    let sent = run(
        home,
        credential,
        &["chat", "send", "--chat", chat, "first use"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let allowed = run(home, credential, &["approval", "allow", &approval]);
    assert!(
        allowed.contains(&format!("Allowed {approval} for run {run_id}.")),
        "{allowed}"
    );
    wait_for_run_status(home, credential, &run_id, "succeeded");
}

/// Pairs a Local Computer into a fresh Space and creates one Bot on it, then
/// approves the Bot's first use of the Computer.
fn local_computer(directory: tempfile::TempDir, provider: &str, script: &Script) -> LocalComputer {
    let computer = bare_local_computer(directory, provider);
    approve_first_use(&computer.home, &computer.credential, &computer.chat, script);

    computer
}

/// Pairs a Local Computer into a fresh Space and creates one Bot on it.
///
/// The pairing and the Bot creation take the paths a User takes, and the Bot
/// names the Local Computer explicitly because a new Bot defaults to Hosted.
/// A `directory` outside `/tmp` keeps the sandbox's fresh `/tmp` out of a
/// fence assertion.
fn bare_local_computer(directory: tempfile::TempDir, provider: &str) -> LocalComputer {
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, url) = space_with_admin(directory.path(), Some(provider));
    let paired = pair_computer(&home, &credential, &url, &directory.path().join("machine"));
    let created = run(
        &home,
        &credential,
        &["bot", "create", "Scout", "--computer", "local"],
    );
    let bot = first_word(&field(&created, "Created Bot "));
    let chat = field(&created, "Chat:");
    assert_eq!(
        field(&created, "Computer:"),
        paired.computer,
        "an explicit Local Computer creates the Bot there"
    );
    assert!(
        paired.listed.lines().any(|line| {
            line.starts_with(&format!("{}  ", paired.computer))
                && line.contains("  local  ")
                && line.contains("  online  ")
        }),
        "`computer list` shows the paired Local Computer: {}",
        paired.listed
    );

    LocalComputer {
        daemon: paired.daemon,
        server: Some(server),
        home,
        credential,
        machine: paired.machine,
        workspace: paired.workspace,
        url,
        paired: paired.paired,
        listed: paired.listed,
        created,
        computer: paired.computer,
        bot,
        chat,
        directory,
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_works_on_its_computer_with_tools() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "write_file",
        serde_json::json!({"path": "hello.txt", "content": "hello neha"}),
    );
    script.call("read_file", serde_json::json!({"path": "hello.txt"}));
    script.say("The file says hello neha.");
    script.call("shell", serde_json::json!({"command": "printf 42"}));
    script.say("The command printed 42.");

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));
    let computer = field(&created, "Computer:");
    let chat = field(&created, "Chat:");

    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--bot", &bot, "make hello.txt"],
    );
    assert!(sent.contains("The file says hello neha."), "{sent}");
    let run_id = field(&sent, "run ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(shown.contains("write_file"), "{shown}");
    assert!(shown.contains("read_file"), "{shown}");
    assert!(shown.contains("hello neha"), "{shown}");
    let workspace = home.join("workspaces").join(&computer).join(&bot);
    assert_eq!(
        std::fs::read_to_string(workspace.join("hello.txt")).unwrap(),
        "hello neha"
    );

    let followed = cli(
        &home,
        &credential,
        &["chat", "send", "--bot", &bot, "--follow", "run printf 42"],
    );
    let stdout = String::from_utf8_lossy(&followed.stdout);
    let stderr = String::from_utf8_lossy(&followed.stderr);
    assert!(followed.status.success(), "stderr: {stderr}");
    assert!(stdout.contains("The command printed 42."), "{stdout}");
    assert!(stderr.contains("shell"), "stderr: {stderr}");
    let second_run = field(&stdout, "run ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let shown = run(&home, &credential, &["run", "show", &second_run]);
    assert!(shown.contains("shell"), "{shown}");
    assert!(shown.contains("42"), "{shown}");

    let _ = chat;
    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_plan_prints_what_the_bot_planned() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "plan",
        serde_json::json!({"entries": [
            {"title": "Read the receipts", "state": "done"},
            {"title": "Buy the pass", "state": "doing"},
        ]}),
    );
    script.call(
        "plan",
        serde_json::json!({"entries": [
            {"title": "Read the receipts", "state": "done"},
            {"title": "Buy the pass", "state": "done"},
            {"title": "Email finance", "state": "pending"},
        ]}),
    );
    script.say("Done.");

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    run(&home, &credential, &["bot", "create", "Scout"]);

    let sent = run(&home, &credential, &["chat", "send", "do the work"]);
    assert!(sent.contains("Done."), "{sent}");
    let run_id = field(&sent, "run ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();

    // `run plan` prints the newest list the record holds, with each line's
    // state; it writes nothing, so a second read prints the same answer.
    let plan = run(&home, &credential, &["run", "plan", &run_id]);
    assert!(
        plan.starts_with(&format!("Plan for run {run_id}: 2 of 3 done\n")),
        "{plan}"
    );
    assert!(plan.contains("  [done] Read the receipts"), "{plan}");
    assert!(plan.contains("  [done] Buy the pass"), "{plan}");
    assert!(plan.contains("  [pending] Email finance"), "{plan}");
    let again = run(&home, &credential, &["run", "plan", &run_id]);
    assert_eq!(again, plan, "the command changes nothing");

    // A Run that kept no plan says so.
    script.say("No plan needed.");
    let plain = run(&home, &credential, &["chat", "send", "just answer"]);
    let plain_id = field(&plain, "run ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let plan = run(&home, &credential, &["run", "plan", &plain_id]);
    assert!(plan.contains(": no plan"), "{plan}");

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_runs_a_space_and_chats_with_a_bot() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let (provider, provider_task) = fake_provider().await;

    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");

    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    assert!(run(&home, &credential, &["whoami"]).contains("Ada"));

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&credential).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }

    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &provider,
            "--model",
            "test-model",
        ],
    );
    assert!(run(&home, &credential, &["model", "list"]).contains("test-model"));

    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = field(&created, "Created Bot ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let chat = field(&created, "Chat:");
    assert!(run(&home, &credential, &["bot", "list"]).contains("Scout"));
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("workspace"), "{shown}");

    // The Bot the test made is the one `chat send` uses without an identifier.
    run(&home, &credential, &["bot", "primary", "set", &bot]);
    let sent = run(&home, &credential, &["chat", "send", "hello"]);
    assert!(sent.contains("Hello from fake"), "{sent}");

    let read = run(&home, &credential, &["chat", "read", &chat]);
    assert!(read.contains("User: hello"), "{read}");
    assert!(read.contains("Bot: Hello from fake"), "{read}");

    let run_id = field(&sent, "run ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let shown_run = run(&home, &credential, &["run", "show", &run_id]);
    assert!(shown_run.contains("succeeded"), "{shown_run}");

    drop(server);

    let (restarted, new_url, _) = serve(&home);
    std::fs::remove_file(&credential).unwrap();
    run(
        &home,
        &credential,
        &["login", "--name", "Ada", "--server", &new_url],
    );
    let read_again = run(&home, &credential, &["chat", "read", &chat]);
    assert!(read_again.contains("Hello from fake"), "{read_again}");

    // The sealed Provider key and the recorded history still work after a
    // restart.
    let sent_again = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "again"],
    );
    assert!(sent_again.contains("Hello from fake"), "{sent_again}");
    drop(restarted);

    provider_task.abort();
    assert!(!url.is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn task_board_and_grant_cli_round_trip() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let group = first_word(&field(
        &run(&home, &credential, &["group", "create", "Project"]),
        "Created Group ",
    ));
    let _scout = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Scout"]),
        "Created Bot ",
    ));

    run(
        &home,
        &credential,
        &["group", "grant", "set", &group, "--bot", "Scout", "post"],
    );
    let board = first_word(&field(
        &run(
            &home,
            &credential,
            &[
                "board", "create", "Launch", "--bot", "Scout", "--tag", "ops",
            ],
        ),
        "Created Board ",
    ))
    .trim_end_matches('.')
    .to_owned();
    let listed = run(&home, &credential, &["board", "list"]);
    assert!(listed.contains("Launch"), "{listed}");
    run(&home, &credential, &["board", "attach", &group, &board]);
    let shown = run(&home, &credential, &["board", "show", &board]);
    assert!(shown.contains("Launch"), "{shown}");
    run(
        &home,
        &credential,
        &["board", "update", &board, "--clear-bots"],
    );
    let empty = run(&home, &credential, &["board", "show", &board]);
    assert!(empty.contains("0 claimant(s)"), "{empty}");

    let created = run(
        &home,
        &credential,
        &[
            "task", "create", "--group", &group, "--tag", "ops", "ship it",
        ],
    );
    let task = first_word(&created);
    assert!(created.contains("ready"), "{created}");
    let tasks = run(&home, &credential, &["task", "list", "--group", &group]);
    assert!(tasks.contains(&task), "{tasks}");
    assert!(tasks.contains("ready"), "{tasks}");
    let by_board = run(&home, &credential, &["task", "list", "--board", &board]);
    assert!(by_board.contains(&task), "{by_board}");
    let updated = run(
        &home,
        &credential,
        &["task", "update", &task, "--clear-tags"],
    );
    assert!(updated.contains("ready"), "{updated}");
    let by_board = run(&home, &credential, &["task", "list", "--board", &board]);
    assert!(!by_board.contains(&task), "{by_board}");
    let threads = run(&home, &credential, &["group", "threads", &group]);
    assert!(threads.contains("ship it"), "{threads}");
    let canceled = run(&home, &credential, &["task", "cancel", &task]);
    assert!(canceled.contains("canceled"), "{canceled}");

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn group_commands_manage_members_and_a_send_follows_every_run() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let member_credential = directory.path().join("member").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let invitation = run(&home, &credential, &["invitation", "create"]);
    let link = field(&invitation, "Invitation: ");
    run(&home, &member_credential, &["join", &link, "--name", "Eve"]);

    let scout_created = run(&home, &credential, &["bot", "create", "Scout"]);
    let scout = first_word(&field(&scout_created, "Created Bot "));
    let scout_chat = field(&scout_created, "Chat:");
    let helper = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Helper"]),
        "Created Bot ",
    ));
    for bot in [&scout, &helper] {
        run(&home, &credential, &["bot", "share", bot, "--user", "Eve"]);
    }

    let created = run(
        &home,
        &credential,
        &[
            "group", "create", "Project", "--user", "Eve", "--bot", "Scout",
        ],
    );
    let group = first_word(&field(&created, "Created Group "));
    let listed = run(&home, &credential, &["group", "list"]);
    assert!(listed.contains(&format!("{group}  Project")), "{listed}");
    let shown = run(&home, &credential, &["group", "show", &group]);
    assert!(shown.contains("Eve"), "{shown}");
    assert!(shown.contains(&format!("bot {scout}  Scout")), "{shown}");

    run(
        &home,
        &credential,
        &["group", "member", "remove", &group, "--user", "Eve"],
    );
    assert!(
        !run(&home, &credential, &["group", "show", &group]).contains("Eve"),
        "the User was removed by name"
    );
    let eve = field(&run(&home, &member_credential, &["whoami"]), "Id: ");
    run(
        &home,
        &credential,
        &["group", "member", "add", &group, "--user", &eve],
    );
    assert!(
        run(&home, &credential, &["group", "show", &group]).contains("Eve"),
        "the User was added by identifier"
    );

    run(
        &home,
        &credential,
        &["group", "member", "add", &group, "--bot", "Helper"],
    );
    assert!(
        run(&home, &credential, &["group", "show", &group]).contains("Helper"),
        "the Bot was added by name"
    );
    run(
        &home,
        &credential,
        &["group", "member", "remove", &group, "--bot", &helper],
    );
    assert!(
        !run(&home, &credential, &["group", "show", &group]).contains("Helper"),
        "the Bot was removed by identifier"
    );
    run(
        &home,
        &credential,
        &["group", "member", "add", &group, "--bot", &helper],
    );

    script.say("Scout reply.");
    let sent = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--group",
            &group,
            "--bot",
            "Scout",
            "--user",
            "Eve",
            "hello Scout",
        ],
    );
    assert!(sent.contains("Scout reply."), "{sent}");
    assert!(sent.contains("  run "), "{sent}");

    // The reply id comes from the same Group record the CLI sends into.
    let loaded = neha_app::client::test_support::load_credential_from(&credential).unwrap();
    let messages = neha_app::client::command(
        &loaded,
        neha::surface::CommandCall::ConversationRead {
            conversation: group.parse().unwrap(),
            from: None,
            thread: None,
        },
    )
    .await
    .unwrap();
    let reply = messages
        .as_array()
        .unwrap()
        .iter()
        .find(|message| message["author"]["kind"] == "bot" && message["text"] == "Scout reply.")
        .unwrap()["id"]
        .as_str()
        .unwrap()
        .to_owned();
    script.say("Reply to the Bot.");
    let replied = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--group",
            &group,
            "--reply-to",
            &reply,
            "answer that",
        ],
    );
    assert!(replied.contains("Reply to the Bot."), "{replied}");

    script.say("Everyone reply.");
    script.say("Everyone reply.");
    let everyone = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--group",
            &group,
            "--all-bots",
            "hello both",
        ],
    );
    assert_eq!(
        everyone.matches("Everyone reply.").count(),
        2,
        "every addressed Bot's reply is printed: {everyone}"
    );
    assert_eq!(everyone.matches("  run ").count(), 2, "{everyone}");
    assert_eq!(script.requests(), 4, "{everyone}");

    let refused = cli(
        &home,
        &credential,
        &["chat", "send", "--group", &group, "--cwd", "/tmp", "hello"],
    );
    assert!(!refused.status.success(), "a Group refuses --cwd");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("Group send cannot name"),
        "{:?}",
        refused.stderr
    );
    let sheet = directory.path().join("groupledger.csv");
    std::fs::write(&sheet, "a,b\n1,2\n").unwrap();
    script.say("The Group file arrived.");
    let sent_file = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--group",
            &group,
            "--bot",
            "Scout",
            "--file",
            sheet.to_str().unwrap(),
            "read the Group ledger",
        ],
    );
    assert!(sent_file.contains("The Group file arrived."), "{sent_file}");
    assert!(sent_file.contains("groupledger.csv"), "{sent_file}");
    let group_files = run(&home, &credential, &["chat", "files", "--group", &group]);
    let group_file = first_word(&group_files);
    assert!(group_files.contains("groupledger.csv"), "{group_files}");

    // The same File name in a Chat is a search decoy: --group must narrow the
    // answer to the Group's own File.
    script.say("The Chat file arrived.");
    run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &scout_chat,
            "--file",
            sheet.to_str().unwrap(),
            "read the Chat ledger",
        ],
    );
    let chat_file = first_word(&run(
        &home,
        &credential,
        &["chat", "files", "--chat", &scout_chat],
    ));
    assert_ne!(group_file, chat_file);
    let found = run(
        &home,
        &credential,
        &["search", "groupledger", "--group", &group],
    );
    assert!(found.contains(&format!("(File {group_file})")), "{found}");
    assert!(!found.contains(&format!("(File {chat_file})")), "{found}");

    let listening = run(
        &home,
        &credential,
        &["group", "bot", "subscribe", &group, &scout, "new_threads"],
    );
    assert!(listening.contains("answers new_threads"), "{listening}");
    script.say("Listening reply.");
    let heard = run(
        &home,
        &credential,
        &["chat", "send", "--group", &group, "hello listeners"],
    );
    assert!(heard.contains("Listening reply."), "{heard}");
    assert_eq!(heard.matches("  run ").count(), 1, "{heard}");
    script.say("");
    let silent = run(
        &home,
        &credential,
        &["chat", "send", "--group", &group, "silent listener"],
    );
    assert!(silent.contains("(succeeded)"), "{silent}");
    assert!(!silent.contains("Bot:"), "{silent}");
    let mentions = run(
        &home,
        &credential,
        &["group", "bot", "subscribe", &group, &scout, "mentions"],
    );
    assert!(mentions.contains("answers mentions"), "{mentions}");
    let requests = script.requests();
    let ignored = run(
        &home,
        &credential,
        &["chat", "send", "--group", &group, "nobody addressed"],
    );
    assert!(ignored.contains("Sent "), "{ignored}");
    assert!(!ignored.contains("  run "), "{ignored}");
    assert_eq!(
        script.requests(),
        requests,
        "an unaddressed Message starts no Run"
    );

    let refused = cli(&home, &credential, &["group", "leave", &group]);
    assert!(!refused.status.success(), "the Group Owner does not leave");
    let left = run(&home, &member_credential, &["group", "leave", &group]);
    assert_eq!(left.trim(), format!("Left Group {group}."));
    assert!(
        !run(&home, &member_credential, &["group", "list"]).contains(&group),
        "the member no longer lists the Group"
    );
    assert!(
        !cli(&home, &member_credential, &["group", "show", &group])
            .status
            .success(),
        "the member no longer reads the Group"
    );
    let deleted = run(&home, &credential, &["group", "delete", &group]);
    assert_eq!(deleted.trim(), format!("Deleted Group {group}."));
    assert!(
        !run(&home, &credential, &["group", "list"]).contains(&group),
        "the deleted Group is gone"
    );

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn deleting_a_bot_keeps_its_group_history_and_tombstone() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-delete-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    let computer = local_computer(directory, &base, &script);
    let group = first_word(&field(
        &run(
            &computer.home,
            &computer.credential,
            &["group", "create", "Archive", "--bot", &computer.bot],
        ),
        "Created Group ",
    ));
    script.say("Before deletion.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--group",
            &group,
            "--bot",
            &computer.bot,
            "remember this",
        ],
    );
    assert!(sent.contains("Before deletion."), "{sent}");

    let member_credential = computer.path().join("member").join("credential.json");
    let invitation = run(
        &computer.home,
        &computer.credential,
        &["invitation", "create"],
    );
    run(
        &computer.home,
        &member_credential,
        &["join", &field(&invitation, "Invitation: "), "--name", "Eve"],
    );
    let refused = cli(
        &computer.home,
        &member_credential,
        &["bot", "delete", &computer.bot, "--yes"],
    );
    assert!(!refused.status.success(), "only the Owner deletes a Bot");
    let unconfirmed = cli(
        &computer.home,
        &computer.credential,
        &["bot", "delete", &computer.bot],
    );
    assert!(!unconfirmed.status.success(), "a script must pass --yes");
    let error = String::from_utf8_lossy(&unconfirmed.stderr);
    assert!(error.contains("--yes"), "{error}");
    assert!(
        run(
            &computer.home,
            &computer.credential,
            &["bot", "show", &computer.bot]
        )
        .contains("Scout"),
        "the unconfirmed delete left the Bot in place"
    );

    if tty_available() {
        let mut terminal = TtyCli::spawn(
            &computer.home,
            &computer.credential,
            &["bot", "delete", &computer.bot],
        );
        terminal.expect_containing("Delete Bot ");
        terminal.answer("no");
        let (succeeded, output) = terminal.finish();
        assert!(
            !succeeded,
            "a declined confirmation deletes nothing: {output}"
        );
        assert!(output.contains("not confirmed"), "{output}");
        assert!(
            run(
                &computer.home,
                &computer.credential,
                &["bot", "show", &computer.bot]
            )
            .contains("Scout"),
            "the declined delete left the Bot in place"
        );
    }

    let deleted = run(
        &computer.home,
        &computer.credential,
        &["bot", "delete", &computer.bot, "--yes"],
    );
    assert_eq!(deleted.trim(), format!("Deleted Bot {}.", computer.bot));
    assert!(
        !cli(
            &computer.home,
            &computer.credential,
            &["bot", "show", &computer.bot],
        )
        .status
        .success(),
        "the deleted Bot is no longer readable"
    );
    assert!(
        !run(&computer.home, &computer.credential, &["bot", "list"]).contains(&computer.bot),
        "the deleted Bot leaves the roster"
    );
    let shown = run(
        &computer.home,
        &computer.credential,
        &["group", "show", &group],
    );
    assert!(!shown.contains(&computer.bot), "{shown}");
    let history = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", "--group", &group],
    );
    assert!(history.contains("User: remember this"), "{history}");
    assert!(history.contains("Bot: Before deletion."), "{history}");

    let loaded =
        neha_app::client::test_support::load_credential_from(&computer.credential).unwrap();
    let group_view = neha_app::client::command(
        &loaded,
        neha::surface::CommandCall::GroupShow {
            group: group.parse().unwrap(),
        },
    )
    .await
    .unwrap();
    assert!(
        group_view["deleted_bots"]
            .as_array()
            .unwrap()
            .iter()
            .any(|tombstone| {
                tombstone["bot"].as_str() == Some(computer.bot.as_str())
                    && tombstone["name"].as_str() == Some("Scout")
            }),
        "the Group keeps the deleted Bot's tombstone: {group_view}"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_noninteractive_group_send_reports_every_waiting_approval() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);
    let helper = first_word(&field(
        &run(
            &computer.home,
            &computer.credential,
            &["bot", "create", "Helper", "--computer", "local"],
        ),
        "Created Bot ",
    ));
    let helper_chat = run(&computer.home, &computer.credential, &["bot", "list"]);
    let helper_chat = helper_chat
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some("Helper"))
        .and_then(|line| line.rsplit("chat ").next())
        .unwrap()
        .trim()
        .to_owned();
    approve_first_use(&computer.home, &computer.credential, &helper_chat, &script);
    let group = first_word(&field(
        &run(
            &computer.home,
            &computer.credential,
            &[
                "group",
                "create",
                "Review",
                "--bot",
                &computer.bot,
                "--bot",
                &helper,
            ],
        ),
        "Created Group ",
    ));
    for bot in [&computer.bot, &helper] {
        run(
            &computer.home,
            &computer.credential,
            &[
                "rule",
                "add",
                "--bot",
                bot,
                "--effect",
                "ask",
                "--tool",
                "shell",
                "--command-prefix",
                "printf",
            ],
        );
    }
    let rules = run(&computer.home, &computer.credential, &["rule", "list"]);
    assert_eq!(
        rules.lines().count(),
        2,
        "both Bots have an Ask rule: {rules}"
    );
    assert!(rules.contains(&computer.bot), "{rules}");
    assert!(rules.contains(&helper), "{rules}");
    // Both Bots ask the Model before either can finish its tool call. Queue
    // both calls first so one Bot cannot consume the other's final text.
    for bot in [&computer.bot, &helper] {
        script.call(
            "shell",
            serde_json::json!({"command": format!("printf {bot}")}),
        );
    }
    for _ in [&computer.bot, &helper] {
        script.say("The Group action ran.");
    }

    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--group", &group, "--all-bots", "review"],
    );
    let mut approvals = Vec::new();
    for line in sent.lines().filter(|line| line.starts_with("run ")) {
        if line.contains("is waiting for approval ") {
            approvals.push(waiting_run(line));
        }
    }
    assert_eq!(
        approvals.len(),
        2,
        "both waiting approvals are reported: {sent}"
    );
    assert_eq!(
        sent.matches("is waiting for approval ").count(),
        2,
        "{sent}"
    );
    assert_eq!(script.requests(), 6, "{sent}");
    for (run_id, approval) in approvals {
        run(
            &computer.home,
            &computer.credential,
            &["approval", "allow", &approval],
        );
        wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    }

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_group_approval_offers_no_always_allow() {
    if !local_computer_ready() || !tty_available() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);
    let group = first_word(&field(
        &run(
            &computer.home,
            &computer.credential,
            &["group", "create", "Review", "--bot", &computer.bot],
        ),
        "Created Group ",
    ));
    run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "ask",
            "--tool",
            "shell",
            "--command-prefix",
            "printf",
        ],
    );
    script.call("shell", serde_json::json!({"command": "printf group"}));
    script.say("The Group action was allowed.");
    let mut terminal = TtyCli::spawn(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--group",
            &group,
            "--bot",
            &computer.bot,
            "review",
        ],
    );
    terminal.expect_containing("Approval ");
    terminal.answer("a");
    let (succeeded, output) = terminal.finish();
    assert!(succeeded, "{output}");
    assert!(output.contains("The Group action was allowed."), "{output}");
    assert!(!output.contains("Always allow"), "{output}");
    assert!(output.contains("[a]llow / [d]eny / [q]uit"), "{output}");

    drop(computer);
    provider_task.abort();
}

/// The code an Authenticator shows for a base32 key at a time step (RFC
/// 6238), worked out here from the specification rather than the Space's own
/// code.
fn authenticator_code_at(secret: &str, step: u64) -> String {
    use hmac::{Hmac, KeyInit, Mac};
    let seed = data_encoding::BASE32_NOPAD
        .decode(secret.as_bytes())
        .unwrap();
    let mut mac = Hmac::<sha1::Sha1>::new_from_slice(&seed).unwrap();
    mac.update(&step.to_be_bytes());
    let digest = mac.finalize().into_bytes();
    let offset = usize::from(digest[digest.len() - 1] & 0x0f);
    let binary = u32::from_be_bytes([
        digest[offset] & 0x7f,
        digest[offset + 1],
        digest[offset + 2],
        digest[offset + 3],
    ]);
    format!("{:06}", binary % 1_000_000)
}

/// The current time step.
fn now_step() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_secs()
        / 30
}

/// A code the Space has not seen: the nearest step within its skew that is
/// past every step `used` holds, which it then records. A code passes once,
/// and the Space never takes a step older than the last one it took.
fn fresh_code(secret: &str, used: &mut Vec<u64>) -> String {
    let now = now_step();
    let step = [now, now + 1]
        .into_iter()
        .find(|step| used.iter().all(|taken| taken < step))
        .expect("a step ahead of the last used one");
    used.push(step);
    authenticator_code_at(secret, step)
}

/// A code the seed never shows at the current step: the fresh one with its
/// first digit flipped.
fn wrong_code(secret: &str) -> String {
    let right = authenticator_code_at(secret, now_step());
    format!(
        "{}{}",
        if right.starts_with('0') { '1' } else { '0' },
        &right[1..]
    )
}

/// The CLI turns an Authenticator on with a code and signs in with one after
/// the password. Removal needs a code as well; the Space's own test covers it,
/// as a third code would wait for the next step.
#[test]
fn the_cli_turns_on_an_authenticator_and_signs_in_with_a_code() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);

    // The key appears once, and one code turns the Authenticator on.
    let setup = run(&home, &credential, &["authenticator", "setup"]);
    let secret = setup
        .lines()
        .find_map(|line| line.strip_prefix("Key: "))
        .expect("the setup prints a key")
        .to_owned();
    assert!(setup.contains("otpauth://totp/Ada?secret="), "{setup}");
    let mut used = Vec::new();
    let confirmed = run(
        &home,
        &credential,
        &["authenticator", "confirm", &fresh_code(&secret, &mut used)],
    );
    assert!(confirmed.contains("Authenticator is on"), "{confirmed}");

    // A password alone no longer signs in; a wrong code is refused, and the
    // code from the app signs the terminal in.
    let login = ["login", "--name", "Ada", "--server", &url];
    let without_code = cli_command(&home, &credential)
        .args(login)
        .env_remove("NEHA_AUTHENTICATOR_CODE")
        .output()
        .unwrap();
    assert!(
        !without_code.status.success(),
        "a password alone earns no session: {}",
        String::from_utf8_lossy(&without_code.stdout)
    );
    let refused = cli_command(&home, &credential)
        .args(login)
        .env("NEHA_AUTHENTICATOR_CODE", wrong_code(&secret))
        .output()
        .unwrap();
    assert!(!refused.status.success(), "a wrong code is refused");
    let signed_in = cli_command(&home, &credential)
        .args(login)
        .env("NEHA_AUTHENTICATOR_CODE", fresh_code(&secret, &mut used))
        .output()
        .unwrap();
    assert!(
        signed_in.status.success(),
        "{}",
        String::from_utf8_lossy(&signed_in.stderr)
    );
    assert!(
        String::from_utf8_lossy(&signed_in.stdout).contains("Signed in"),
        "the code signs the terminal in"
    );
    let who = run(&home, &credential, &["whoami"]);
    assert!(who.contains("Ada"), "{who}");

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_travels_between_a_user_and_a_bot() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let downloads = directory.path().join("downloads");
    std::fs::create_dir(&downloads).unwrap();
    let notes = directory.path().join("notes.txt");
    std::fs::write(&notes, "the quick brown fox\n").unwrap();
    let notes = notes.to_str().unwrap();
    let (base, script, provider_task) = scripted_provider().await;

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));
    let computer = field(&created, "Computer:");
    let chat = field(&created, "Chat:");

    // A Message needs text, a File, or both.
    let nothing = cli(&home, &credential, &["chat", "send"]);
    assert!(!nothing.status.success());
    assert!(
        String::from_utf8_lossy(&nothing.stderr).contains("--file"),
        "stderr: {}",
        String::from_utf8_lossy(&nothing.stderr)
    );

    // A File alone is a Message.
    script.say("Got the file.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--bot", &bot, "--file", notes],
    );
    assert!(sent.contains("Got the file."), "{sent}");
    let file = field(&sent, "file ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let read = run(&home, &credential, &["chat", "read", &chat]);
    assert!(read.contains(&format!("User:\n  file {file}")), "{read}");
    let listed = run(&home, &credential, &["chat", "files", "--bot", &bot]);
    assert!(
        listed.contains(&format!("{file}  notes.txt  20 bytes  text/plain")),
        "{listed}"
    );

    // The default destination is the current directory, under the File's name.
    let got = cli_in(
        Some(&downloads),
        &home,
        &credential,
        &["file", "get", &file],
    );
    assert!(
        got.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&got.stderr)
    );
    assert!(
        String::from_utf8_lossy(&got.stdout).contains("notes.txt"),
        "stdout: {}",
        String::from_utf8_lossy(&got.stdout)
    );
    assert_eq!(
        std::fs::read_to_string(downloads.join("notes.txt")).unwrap(),
        "the quick brown fox\n"
    );
    // It never replaces a file the User already has.
    let again = cli_in(
        Some(&downloads),
        &home,
        &credential,
        &["file", "get", &file],
    );
    assert!(!again.status.success());
    assert!(String::from_utf8_lossy(&again.stderr).contains("already exists"));

    // The Bot uses its CLI instead of File tools: it gets the File into its
    // Workspace, then sends one back as a Bot Message.
    // Run from another directory: without --out, the CLI still writes into
    // the Bot's Workspace (its HOME), not the shell's current directory.
    let get = format!("cd /tmp && neha file get {file}");
    script.call("shell", serde_json::json!({"command": get}));
    script.call(
        "shell",
        serde_json::json!({"command": "printf 'hosted result' > result.txt"}),
    );
    script.call(
        "shell",
        serde_json::json!({"command": "neha chat send --file result.txt 'Here is the result.'"}),
    );
    script.say("Done.");
    let answered = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "please answer"],
    );
    assert!(answered.contains("Done."), "{answered}");
    let workspace = home.join("workspaces").join(&computer).join(&bot);
    // The implicit download landed in the Bot's Workspace even though the
    // shell's current directory was /tmp.
    assert_eq!(
        std::fs::read_to_string(workspace.join("notes.txt")).unwrap(),
        "the quick brown fox\n"
    );
    assert_eq!(
        std::fs::read_to_string(workspace.join("result.txt")).unwrap(),
        "hosted result"
    );
    let read = run(&home, &credential, &["chat", "read", &chat]);
    let delivered = bot_file_id(&read, "Here is the result.");
    assert_ne!(delivered, file, "the Bot delivered a new File");
    let out = downloads.join("fetched.txt");
    run(
        &home,
        &credential,
        &["file", "get", &delivered, "--out", out.to_str().unwrap()],
    );
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "hosted result");

    // A File the Space cannot hold never leaves this machine.
    let big = directory.path().join("big.bin");
    std::fs::File::create(&big)
        .unwrap()
        .set_len(neha::file::MAX_FILE_BYTES + 1)
        .unwrap();
    let refused = cli(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat,
            "--file",
            big.to_str().unwrap(),
        ],
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("at most"));
    let listed = run(&home, &credential, &["chat", "files", "--chat", &chat]);
    assert_eq!(
        listed.lines().count(),
        2,
        "the user's File and the Bot's result: {listed}"
    );

    // A File the Space does not hold is refused by name.
    let missing = cli(
        &home,
        &credential,
        &["file", "get", &neha::id::Id::new().to_string()],
    );
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("not_found"));

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_file_travels_through_a_local_computers_cli() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-file-")
        .tempdir_in("/var/tmp")
        .expect("the File test needs a writable /var/tmp");
    let computer = local_computer(directory, &base, &script);
    let folder = computer.workspace.join(&computer.bot);
    let notes = computer.path().join("notes.txt");
    std::fs::write(&notes, "over the channel\n").unwrap();

    script.say("Got the note.");
    run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "--file",
            notes.to_str().unwrap(),
        ],
    );
    let listed = run(
        &computer.home,
        &computer.credential,
        &["chat", "files", "--bot", &computer.bot],
    );
    let file = first_word(listed.lines().next().expect("the uploaded File is listed"));

    // The skill's commands run by name in the bwrap sandbox and use the run
    // token from the shell environment, not the User's saved credential.
    script.call(
        "shell",
        serde_json::json!({"command": "printf %s \"$NEHA_BOT_TOKEN\""}),
    );
    script.call(
        "shell",
        serde_json::json!({"command": format!("neha file get {file}")}),
    );
    script.call(
        "shell",
        serde_json::json!({"command": "printf 'local result' > result.txt"}),
    );
    script.call(
        "shell",
        serde_json::json!({"command": "neha chat send --file result.txt 'Local result.'"}),
    );
    script.say("Sent it back.");
    let answered = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "send it back"],
    );
    assert!(answered.contains("Sent it back."), "{answered}");
    let run_id = first_word(&field(&answered, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.contains("[redacted]"),
        "the token is redacted in the record: {shown}"
    );
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    let delivered = bot_file_id(&read, "Local result.");
    let out = computer.path().join("downloaded.txt");
    run(
        &computer.home,
        &computer.credential,
        &["file", "get", &delivered, "--out", out.to_str().unwrap()],
    );
    assert_eq!(std::fs::read_to_string(&out).unwrap(), "local result");
    assert_eq!(
        std::fs::read_to_string(folder.join("notes.txt")).unwrap(),
        "over the channel\n"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_download_needs_a_space_name_only_when_the_destination_is_implicit() {
    let directory = tempfile::tempdir().unwrap();
    let credential = directory.path().join("session").join("credential.json");
    std::fs::create_dir_all(credential.parent().unwrap()).unwrap();
    let (space, space_task) = unnamed_file_server(b"the unnamed bytes").await;
    std::fs::write(
        &credential,
        serde_json::json!({
            "url": space,
            "token": "test-token",
            "account": {
                "id": neha::id::Id::new().to_string(),
                "display_name": "Ada",
                "is_admin": true,
            },
        })
        .to_string(),
    )
    .unwrap();
    let file = neha::id::Id::new().to_string();

    // A path named with --out is the destination, so the missing name is fine.
    let out = directory.path().join("explicit.bin");
    let got = cli_in(
        Some(directory.path()),
        directory.path(),
        &credential,
        &["file", "get", &file, "--out", out.to_str().unwrap()],
    );
    assert!(
        got.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&got.stderr)
    );
    assert_eq!(std::fs::read(&out).unwrap(), b"the unnamed bytes");
    assert!(
        String::from_utf8_lossy(&got.stdout).contains("explicit.bin"),
        "stdout: {}",
        String::from_utf8_lossy(&got.stdout)
    );

    // Without --out the name would become the destination, so the CLI asks for one.
    let got = cli_in(
        Some(directory.path()),
        directory.path(),
        &credential,
        &["file", "get", &file],
    );
    assert!(!got.status.success());
    let stderr = String::from_utf8_lossy(&got.stderr);
    assert!(stderr.contains("did not name the File"), "{stderr}");
    assert!(stderr.contains("--out"), "{stderr}");

    space_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_message_queues_behind_the_run_in_progress_and_prints_its_place() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;
    // The test holds the runs open, so each Message sees the place the Space
    // recorded for it instead of racing a timer.
    script.hold("First reply.");
    script.hold("Second reply.");
    script.say("Third reply.");

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    run(&home, &credential, &["bot", "create", "Scout"]);

    // The first request starts and holds the Bot while the Provider answers.
    let (first, first_lines, _) = spawn_cli(&home, &credential, &["chat", "send", "first"]);
    let mut first_output = String::new();
    read_until(&first_lines, &mut first_output, "running");
    // `running` only says the Run's start is recorded. Wait until it has asked
    // the Provider so the held reply is in flight.
    wait_until("the first run to ask the Provider", || {
        script.requests() >= 1
    });

    // A Message sent with `--queue` waits behind the working Run without
    // stopping it.
    let (second, second_lines, _) =
        spawn_cli(&home, &credential, &["chat", "send", "--queue", "second"]);
    let mut second_output = String::new();
    read_until(&second_lines, &mut second_output, "queued (position 2)");
    // The first Run keeps its held reply and answers before the second starts.
    script.release();
    read_until(&first_lines, &mut first_output, "First reply.");
    read_until(&second_lines, &mut second_output, "running");
    wait_until("the second run to ask the Provider", || {
        script.requests() >= 2
    });

    // A third Message queues behind the second Run the same way.
    let (third, third_lines, _) =
        spawn_cli(&home, &credential, &["chat", "send", "--queue", "third"]);
    let mut third_output = String::new();
    read_until(&third_lines, &mut third_output, "queued (position 2)");
    script.release();

    let (first_ok, first_output) = finish(first, first_lines, first_output);
    let (second_ok, second_output) = finish(second, second_lines, second_output);
    let (third_ok, third_output) = finish(third, third_lines, third_output);

    assert!(first_ok, "the first send failed:\n{first_output}");
    assert!(first_output.contains("First reply."), "{first_output}");
    assert!(second_ok, "the second send failed:\n{second_output}");
    assert!(second_output.contains("Second reply."), "{second_output}");
    assert!(third_ok, "the third send failed:\n{third_output}");
    assert!(third_output.contains("Third reply."), "{third_output}");
    assert_eq!(
        script.requests(),
        3,
        "three Runs asked the Provider once each"
    );

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_steer_command_joins_the_run_in_progress() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;
    script.hold("First reply.");
    script.say("Reply after the steer.");

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    run(&home, &credential, &["bot", "create", "Scout"]);

    let (first, first_lines, _) = spawn_cli(&home, &credential, &["chat", "send", "first"]);
    let mut first_output = String::new();
    read_until(&first_lines, &mut first_output, "running");
    wait_until("the first run to ask the Provider", || {
        script.requests() >= 1
    });

    // `--steer` joins the working Run; the command says so and then follows
    // that same Run to its answer.
    let (second, second_lines, _) =
        spawn_cli(&home, &credential, &["chat", "send", "--steer", "second"]);
    let mut second_output = String::new();
    read_until(&second_lines, &mut second_output, "steered");
    script.release();

    let (first_ok, first_output) = finish(first, first_lines, first_output);
    let (second_ok, second_output) = finish(second, second_lines, second_output);
    assert!(first_ok, "the first send failed:\n{first_output}");
    assert!(second_ok, "the steered send failed:\n{second_output}");
    assert!(
        first_output.contains("Reply after the steer."),
        "{first_output}"
    );
    assert!(
        second_output.contains("Reply after the steer."),
        "{second_output}"
    );
    assert!(
        !second_output.contains("queued"),
        "a steer starts no Run: {second_output}"
    );
    assert_eq!(
        script.requests(),
        2,
        "the steered Run asks the Provider once more"
    );

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_failed_run_reports_its_error_and_fails_the_command() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;
    script.fail();

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    run(&home, &credential, &["bot", "create", "Scout"]);

    let failed = cli(&home, &credential, &["chat", "send", "please fail"]);
    let stdout = String::from_utf8_lossy(&failed.stdout);
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(!failed.status.success(), "stdout: {stdout}");
    assert!(stdout.contains("(failed)"), "stdout: {stdout}");
    assert!(stderr.contains("could not answer"), "stderr: {stderr}");

    drop(server);
    provider_task.abort();
}

#[test]
fn an_invitation_without_a_secret_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let output = cli(
        directory.path(),
        &directory.path().join("session").join("credential.json"),
        &["join", "http://127.0.0.1:1/invite", "--name", "Ada"],
    );

    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("no secret"));
}

#[tokio::test(flavor = "multi_thread")]
async fn a_write_outside_the_grants_waits_for_the_owner() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-grant-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    let outside_dir = tempfile::Builder::new()
        .prefix("neha-e2e-grant-folder-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch folder outside the Computer workspace");
    let outside = outside_dir.path().join("outside.txt");
    let computer = bare_local_computer(directory, &base);
    approve_first_use(
        &computer.home,
        &computer.credential,
        &computer.chat,
        &script,
    );

    script.call(
        "write_file",
        serde_json::json!({
            "path": outside.to_string_lossy(),
            "content": "first",
        }),
    );
    script.say("I wrote it.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "write outside"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let shown = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(shown.contains("grant"), "{shown}");
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "first");

    // Always allow grants the folder; a later write runs without a card.
    script.call(
        "write_file",
        serde_json::json!({
            "path": outside.to_string_lossy(),
            "content": "second",
        }),
    );
    script.say("Second write.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "write again"],
    );
    let (run_id, approval) = waiting_run(&sent);
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval, "--always"],
    );
    wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "second");

    script.call(
        "write_file",
        serde_json::json!({
            "path": outside.to_string_lossy(),
            "content": "third",
        }),
    );
    script.say("Third write.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "write once more"],
    );
    assert!(sent.contains("Third write."), "{sent}");
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "third");

    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_owner_grants_access_and_a_run_can_name_its_directory() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-access-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    let granted = directory.path().join("granted");
    std::fs::create_dir(&granted).unwrap();
    let computer = local_computer(directory, &base, &script);

    // The Space refuses a non-absolute grant and one that spells `..`; the CLI
    // checks the input before it is stored.
    for bad in ["relative/path", "/var/tmp/../var/tmp"] {
        let refused = cli(
            &computer.home,
            &computer.credential,
            &["bot", "grant", &computer.bot, bad],
        );
        assert!(!refused.status.success(), "accepted {bad}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains("absolute") || stderr.contains("`..`"),
            "stderr: {stderr}"
        );
    }

    // A fresh Bot writes only its own folder: no full access, no grants.
    let access = run(
        &computer.home,
        &computer.credential,
        &["bot", "access", &computer.bot],
    );
    assert!(access.contains("full access: off"), "{access}");
    assert!(access.contains("grants: none"), "{access}");

    let granted_path = granted.to_str().unwrap().to_owned();
    let granted_access = run(
        &computer.home,
        &computer.credential,
        &["bot", "grant", &computer.bot, &granted_path],
    );
    assert!(
        granted_access.contains("full access: off"),
        "{granted_access}"
    );
    assert!(
        granted_access.contains(&format!("grant {granted_path}")),
        "{granted_access}"
    );

    // Granting the same folder twice is refused, and `bot show` prints the
    // same access lines.
    let duplicate = cli(
        &computer.home,
        &computer.credential,
        &["bot", "grant", &computer.bot, &granted_path],
    );
    assert!(!duplicate.status.success());
    let stderr = String::from_utf8_lossy(&duplicate.stderr);
    assert!(stderr.contains("already has a grant"), "stderr: {stderr}");
    let shown = run(
        &computer.home,
        &computer.credential,
        &["bot", "show", &computer.bot],
    );
    assert!(shown.contains("full access: off"), "{shown}");
    assert!(
        shown.contains(&format!("grant {granted_path}")),
        "`bot show` prints the same lines: {shown}"
    );

    // Turning full access on keeps the grants the Bot already has.
    let full = run(
        &computer.home,
        &computer.credential,
        &["bot", "full-access", &computer.bot, "on", "--yes"],
    );
    assert!(full.contains("full access: on"), "{full}");
    assert!(
        full.contains(&format!("grant {granted_path}")),
        "a grant survives full access: {full}"
    );

    // Turning it off restores the fence without a prompt, grants included.
    let off = run(
        &computer.home,
        &computer.credential,
        &["bot", "full-access", &computer.bot, "off"],
    );
    assert!(off.contains("full access: off"), "{off}");
    assert!(
        off.contains(&format!("grant {granted_path}")),
        "a grant survives turning full access off: {off}"
    );

    // A run's working directory is where its shell starts, and with the fence
    // back it is this run's own write root: the relative write below lands
    // there because the run named it, not because a grant covers it.
    let work = computer.path().join("run-directory");
    std::fs::create_dir(&work).unwrap();
    script.call("shell", serde_json::json!({"command": "pwd > started.txt"}));
    script.say("I worked in the directory.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "--cwd",
            work.to_str().unwrap(),
            "where are you?",
        ],
    );
    assert!(sent.contains("I worked in the directory"), "{sent}");
    assert_eq!(
        std::fs::read_to_string(work.join("started.txt"))
            .unwrap()
            .trim(),
        work.to_str().unwrap()
    );

    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runs_directory_is_writable_for_that_run_alone() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    // Both folders sit outside `/tmp`, which the sandbox replaces with a fresh
    // tmpfs: what the writes below reach is what the host sees.
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-cwd-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    let outside_dir = tempfile::Builder::new()
        .prefix("neha-e2e-cwd-folder-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch folder outside the run's directory");
    let work = directory.path().join("run-directory");
    std::fs::create_dir(&work).unwrap();
    let outside = outside_dir.path().join("outside.txt");
    let computer = local_computer(directory, &base, &script);

    // One run names its working directory: a relative shell write lands there
    // and asks for nothing, while a write to a folder outside it still asks.
    script.call(
        "shell",
        serde_json::json!({"command": "printf cwd > note.txt"}),
    );
    script.call(
        "write_file",
        serde_json::json!({
            "path": outside.to_string_lossy(),
            "content": "outside",
        }),
    );
    script.say("Both writes are done.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "--cwd",
            work.to_str().unwrap(),
            "write in the run's directory",
        ],
    );
    let (run_id, approval) = waiting_run(&sent);

    // The shell wrote inside the run's directory without a card, so the run is
    // already past that action and waits on the one outside it.
    assert_eq!(
        std::fs::read_to_string(work.join("note.txt")).unwrap(),
        "cwd",
        "a relative write in the run's directory must reach the machine"
    );
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.starts_with(&format!("Run {run_id}: waiting")),
        "{shown}"
    );
    assert!(
        shown.contains("shell (succeeded)"),
        "a write inside the run's directory asks for no card:\n{shown}"
    );

    // The waiting card names the write outside it, and the folder it needs.
    let card = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(card.contains("write_file"), "{card}");
    assert!(card.contains("grant"), "{card}");
    assert!(
        card.contains(outside.to_str().unwrap()),
        "the card names the write it would allow:\n{card}"
    );

    // One allow opens that folder for this action only, and the write lands.
    let allowed = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    assert!(
        allowed.contains(&format!("Allowed {approval} for run {run_id}.")),
        "{allowed}"
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert!(
        shown.contains("write_file (succeeded)"),
        "the allowed write must run:\n{shown}"
    );
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "outside");

    // The run's directory granted nothing that outlives the run.
    let shown = run(
        &computer.home,
        &computer.credential,
        &["bot", "show", &computer.bot],
    );
    assert!(
        shown.contains("grants: none"),
        "a run's directory is no grant:\n{shown}"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_folder_name_that_ends_in_a_space_keeps_its_name() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-space-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    // `logs` and `logs ` are two folders. The Space trims and folds a raw path
    // at the edge where the User typed it; every layer after that must keep
    // each component exactly, or the write below lands in the other folder.
    let scratch = tempfile::Builder::new()
        .prefix("neha-e2e-space-name-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch folder outside the Computer's own folders");
    let plain = scratch.path().join("logs");
    let spaced = scratch.path().join("logs ");
    std::fs::create_dir(&plain).unwrap();
    std::fs::create_dir(&spaced).unwrap();
    // A trailing `.` keeps the space inside the string while the User types
    // it: the Space trims the raw path at its boundary and folds the `.` away,
    // so this spelling names the folder whose name ends in a space.
    let spaced_spelling = format!("{}/.", spaced.display());
    let computer = local_computer(directory, &base, &script);

    // A run's working directory keeps its name.
    script.call("shell", serde_json::json!({"command": "pwd > where.txt"}));
    script.say("I worked in the folder.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "--cwd",
            &spaced_spelling,
            "where are you?",
        ],
    );
    assert!(sent.contains("I worked in the folder"), "{sent}");
    let written = spaced.join("where.txt");
    wait_until("the shell to write in the folder with the space", || {
        written.exists()
    });
    assert_eq!(
        std::fs::read_to_string(&written)
            .unwrap()
            .trim_end_matches('\n'),
        spaced.to_str().unwrap(),
        "the run works in the folder its name shows"
    );
    assert!(
        !plain.join("where.txt").exists(),
        "the folder whose name has no space must stay untouched"
    );

    // A granted folder keeps its name the same way.
    let granted = run(
        &computer.home,
        &computer.credential,
        &["bot", "grant", &computer.bot, &spaced_spelling],
    );
    assert!(
        granted.contains(&format!("grant {}", spaced.display())),
        "the grant keeps the folder's name: {granted}"
    );
    script.call(
        "shell",
        serde_json::json!({"command": format!("printf granted > '{}'/granted.txt", spaced.display())}),
    );
    script.say("The grant let me write.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "write in the granted folder",
        ],
    );
    assert!(sent.contains("The grant let me write"), "{sent}");
    assert_eq!(
        std::fs::read_to_string(spaced.join("granted.txt")).unwrap(),
        "granted"
    );
    assert!(
        !plain.join("granted.txt").exists(),
        "the grant must not open the folder whose name has no space"
    );
    // A rule for the recorded directory matches a relative path resolved
    // against it, and the card shows that directory. The daemon receives the
    // action only after the answer.
    let rule = run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "ask",
            "--tool",
            "write_file",
            "--path-prefix",
            &format!("{}/.", spaced.display()),
        ],
    );
    assert!(rule.contains("write_file"), "{rule}");
    script.call(
        "write_file",
        serde_json::json!({"path": "asked.txt", "content": "asked"}),
    );
    script.say("The rule let me ask.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "--cwd",
            &spaced_spelling,
            "write with a rule",
        ],
    );
    let (run_id, approval) = waiting_run(&sent);
    assert!(
        !spaced.join("asked.txt").exists(),
        "an action the rule asks about must not reach the daemon before the answer"
    );
    let card = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(card.contains("write_file"), "{card}");
    assert!(
        card.contains(&format!("{}/asked.txt", spaced.display())),
        "the card shows the recorded directory: {card}"
    );
    let allowed = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    assert!(
        allowed.contains(&format!("Allowed {approval} for run {run_id}.")),
        "{allowed}"
    );
    wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert_eq!(
        std::fs::read_to_string(spaced.join("asked.txt")).unwrap(),
        "asked"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_full_access_writes_outside_the_workspace_until_it_is_turned_off() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-full-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    let outside_dir = tempfile::Builder::new()
        .prefix("neha-e2e-full-folder-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch folder outside the Computer workspace");
    let outside = outside_dir.path().join("outside.txt");
    let computer = bare_local_computer(directory, &base);

    // Full access starts no sandbox, but the first use of this Computer is
    // still the owner's to allow.
    let full = run(
        &computer.home,
        &computer.credential,
        &["bot", "full-access", &computer.bot, "on", "--yes"],
    );
    assert!(full.contains("full access: on"), "{full}");
    script.call(
        "shell",
        serde_json::json!({"command": format!("printf free > {}", outside.display())}),
    );
    script.say("The write reached the machine.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "write outside"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let card = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(
        card.contains("first_use_local"),
        "full access still asks for the first use:\n{card}"
    );
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert!(
        shown.contains("shell (succeeded)"),
        "the shell must run without a sandbox:\n{shown}"
    );
    assert_eq!(
        std::fs::read_to_string(&outside).unwrap(),
        "free",
        "the write must reach the machine outside the Workspace"
    );

    // Turning full access off puts the fence back: the same write is refused,
    // and a shell names no folder a card could grant.
    let off = run(
        &computer.home,
        &computer.credential,
        &["bot", "full-access", &computer.bot, "off"],
    );
    assert!(off.contains("full access: off"), "{off}");
    script.call(
        "shell",
        serde_json::json!({"command": format!("printf fenced > {}", outside.display())}),
    );
    script.say("The fence is back.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "write outside again",
        ],
    );
    assert!(
        !sent.contains("is waiting for approval"),
        "a fenced write asks for no card:\n{sent}"
    );
    assert!(sent.contains("The fence is back."), "{sent}");
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.contains("shell (failed)"),
        "the sandbox must refuse the write:\n{shown}"
    );
    assert_eq!(
        std::fs::read_to_string(&outside).unwrap(),
        "free",
        "the refused write must not reach the machine"
    );
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(listed.trim().is_empty(), "{listed}");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_revokes_a_local_computer_and_its_daemon_stops() {
    if !local_computer_ready() {
        return;
    }
    let directory = tempfile::tempdir().unwrap();
    let mut computer = bare_local_computer(directory, "http://127.0.0.1:1");
    let id = computer.computer.clone();

    let revoked = run(
        &computer.home,
        &computer.credential,
        &["computer", "revoke", &id],
    );
    assert!(
        revoked.contains(&format!("Revoked Computer {id}")),
        "{revoked}"
    );

    let listed = run(&computer.home, &computer.credential, &["computer", "list"]);
    let listed_line = listed
        .lines()
        .find(|line| line.starts_with(&format!("{id}  ")))
        .unwrap_or_else(|| panic!("the record stays listed: {listed}"));
    assert!(listed_line.contains("  offline  "), "{listed}");
    assert!(listed_line.contains("  local  "), "{listed}");

    // The daemon's next reconnect is refused with 401, so it exits rather
    // than retrying forever.
    let daemon = &mut computer.daemon;
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        if daemon
            .child
            .as_mut()
            .unwrap()
            .try_wait()
            .expect("the daemon's status")
            .is_some()
        {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "the daemon must stop after a revoke"
        );
        std::thread::sleep(Duration::from_millis(100));
    }

    // Revoking again is idempotent.
    let again = run(
        &computer.home,
        &computer.credential,
        &["computer", "revoke", &id],
    );
    assert!(again.contains(&format!("Revoked Computer {id}")), "{again}");
}

#[test]
fn a_bot_owner_manages_file_access_from_the_cli() {
    if !local_computer_ready() {
        return;
    }
    // File access belongs to a Local Computer: a new Bot defaults to Hosted,
    // which has only its Workspace and refuses access changes, so this Bot
    // names the Local Computer. The provider is never called here.
    let directory = tempfile::tempdir().unwrap();
    let computer = bare_local_computer(directory, "http://127.0.0.1:1");
    let base = computer.path().to_path_buf();
    let home = computer.home.clone();
    let credential = computer.credential.clone();
    let bot = computer.bot.clone();

    // A grant names an absolute folder: a relative path and a `..` climb are
    // refused. The client does not check this machine's filesystem, because
    // the folder belongs to the Computer that runs the Bot.
    let shared = base.join("shared");
    std::fs::create_dir(&shared).unwrap();
    let shared_path = shared.to_str().unwrap().to_owned();
    let bad = ["shared".to_owned(), format!("{shared_path}/../shared")];
    for bad in &bad {
        let refused = cli(&home, &credential, &["bot", "grant", &bot, bad]);
        assert!(!refused.status.success(), "accepted {bad}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains("absolute") || stderr.contains("`..`"),
            "{bad}: stderr: {stderr}"
        );
    }

    // A folder that is not on the client's machine is still a valid grant:
    // the Computer resolves it when it opens the write root.
    let elsewhere = base.join("on-the-computer");
    let elsewhere_path = elsewhere.to_str().unwrap().to_owned();
    let granted_elsewhere = run(&home, &credential, &["bot", "grant", &bot, &elsewhere_path]);
    assert!(
        granted_elsewhere.contains(&format!("grant {elsewhere_path}")),
        "{granted_elsewhere}"
    );
    let revoked_elsewhere = run(
        &home,
        &credential,
        &["bot", "revoke", &bot, &elsewhere_path],
    );
    assert!(
        !revoked_elsewhere.contains(&format!("grant {elsewhere_path}")),
        "{revoked_elsewhere}"
    );

    // The first grant is stored, and the Bot reports it.
    let granted = run(&home, &credential, &["bot", "grant", &bot, &shared_path]);
    assert!(granted.contains("full access: off"), "{granted}");
    assert!(
        granted.contains(&format!("grant {shared_path}")),
        "{granted}"
    );

    // Taking a grant the Bot never had is refused.
    let never = "/var/tmp/never-granted";
    let refused = cli(&home, &credential, &["bot", "revoke", &bot, never]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains(&format!("the Bot has no grant for {never}")),
        "stderr: {stderr}"
    );

    // `on` keeps the grants and `off` restores the fence without a prompt.
    let on = run(
        &home,
        &credential,
        &["bot", "full-access", &bot, "on", "--yes"],
    );
    assert!(on.contains("full access: on"), "{on}");
    assert!(on.contains(&format!("grant {shared_path}")), "{on}");
    let off = run(&home, &credential, &["bot", "full-access", &bot, "off"]);
    assert!(off.contains("full access: off"), "{off}");
    assert!(off.contains(&format!("grant {shared_path}")), "{off}");

    // Revoking names the folder the way the grant stored it.
    let revoked = run(
        &home,
        &credential,
        &["bot", "revoke", &bot, &format!("{shared_path}/")],
    );
    assert!(revoked.contains("grants: none"), "{revoked}");
    let access = run(&home, &credential, &["bot", "access", &bot]);
    assert!(access.contains("grants: none"), "{access}");

    // A run that is not a terminal must say `--yes` before the sandbox goes.
    let refused = cli(&home, &credential, &["bot", "full-access", &bot, "on"]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("--yes"), "stderr: {stderr}");
    let access = run(&home, &credential, &["bot", "access", &bot]);
    assert!(access.contains("full access: off"), "{access}");

    // A symlink on this machine is just a path: the grant stores the path as
    // typed, because the folder it names may be on the Computer, and revoking
    // the same path takes that grant away.
    let real = base.join("real-folder");
    std::fs::create_dir(&real).unwrap();
    let link = base.join("linked-folder");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let link_path = link.to_str().unwrap().to_owned();
    let symlinked = run(&home, &credential, &["bot", "grant", &bot, &link_path]);
    assert!(
        symlinked.contains(&format!("grant {link_path}")),
        "a grant stores the path as typed: {symlinked}"
    );
    let revoked = run(
        &home,
        &credential,
        &["bot", "revoke", &bot, link.to_str().unwrap()],
    );
    assert!(
        revoked.contains("grants: none"),
        "the same symlink revokes its grant: {revoked}"
    );

    // A granted folder may become a symlink to another granted folder after
    // it was recorded. Revoking the recorded path takes that grant away, not
    // the folder the link now names.
    let first_folder = base.join("first-folder");
    let second_folder = base.join("second-folder");
    std::fs::create_dir(&first_folder).unwrap();
    std::fs::create_dir(&second_folder).unwrap();
    let first_path = first_folder.to_str().unwrap().to_owned();
    let second_path = second_folder.to_str().unwrap().to_owned();
    for path in [&first_path, &second_path] {
        let granted = run(&home, &credential, &["bot", "grant", &bot, path]);
        assert!(granted.contains(&format!("grant {path}")), "{granted}");
    }
    std::fs::rename(&first_folder, base.join("moved-folder")).unwrap();
    std::os::unix::fs::symlink(&second_folder, &first_folder).unwrap();
    let revoked = run(&home, &credential, &["bot", "revoke", &bot, &first_path]);
    assert!(
        revoked.contains(&format!("grant {second_path}")),
        "the other grant must survive: {revoked}"
    );
    assert!(
        !revoked.contains(&format!("grant {first_path}")),
        "the recorded grant is removed, not the link's target: {revoked}"
    );

    // `logs` and `logs ` are two folders the record may show. A revoke names
    // the exact spelling it is given, so a trailing space cannot take the
    // grant for the folder beside it.
    let plain_folder = base.join("logs");
    let spaced_folder = base.join("logs ");
    std::fs::create_dir(&plain_folder).unwrap();
    std::fs::create_dir(&spaced_folder).unwrap();
    let plain_path = plain_folder.to_str().unwrap().to_owned();
    let spaced_path = spaced_folder.to_str().unwrap().to_owned();
    let spaced_spelling = format!("{spaced_path}/.");
    for path in [&plain_path, &spaced_spelling] {
        let granted = run(&home, &credential, &["bot", "grant", &bot, path]);
        assert!(granted.contains("grant "), "{granted}");
    }
    let revoked = run(&home, &credential, &["bot", "revoke", &bot, &spaced_path]);
    assert!(
        revoked.contains(&format!("grant {plain_path}")),
        "the folder without the space keeps its grant: {revoked}"
    );
    assert!(
        !revoked.contains(&format!("grant {spaced_path}\n")),
        "the exact spelling removes the folder with the space: {revoked}"
    );
    let revoked = run(&home, &credential, &["bot", "revoke", &bot, &plain_path]);
    assert!(
        !revoked.contains(&format!("grant {plain_path}\n")),
        "the folder without the space is removed by its own name: {revoked}"
    );
    assert!(
        revoked.contains(&format!("grant {second_path}")),
        "only the earlier grant remains: {revoked}"
    );

    // Two grants that arrive together both survive: each command adds to the
    // list the Space holds instead of writing back a stale copy.
    let concurrent_first = base.join("concurrent-a");
    let concurrent_second = base.join("concurrent-b");
    std::fs::create_dir(&concurrent_first).unwrap();
    std::fs::create_dir(&concurrent_second).unwrap();
    let spawn_grant = |path: &Path| {
        Command::new(BIN)
            .args(["bot", "grant", &bot, path.to_str().unwrap()])
            .env("NEHA_HOME", &home)
            .env("NEHA_CREDENTIAL", &credential)
            .env("NEHA_PASSWORD", PASSWORD)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("neha runs")
    };
    let first_grant = spawn_grant(&concurrent_first);
    let second_grant = spawn_grant(&concurrent_second);
    let first_output = first_grant.wait_with_output().unwrap();
    let second_output = second_grant.wait_with_output().unwrap();
    assert!(
        first_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&first_output.stderr)
    );
    assert!(
        second_output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&second_output.stderr)
    );
    let access = run(&home, &credential, &["bot", "access", &bot]);
    for path in [&concurrent_first, &concurrent_second] {
        assert!(
            access.contains(&format!("grant {}", path.display())),
            "a concurrent grant must survive: {access}"
        );
    }

    drop(computer);
}

#[tokio::test(flavor = "multi_thread")]
async fn an_owner_shares_a_bot_and_a_member_uses_it() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let member_credential = directory.path().join("member").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let (base, script, provider_task) = scripted_provider().await;
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );

    // The invited person joins from the same machine with its own credential.
    let invitation = run(&home, &credential, &["invitation", "create"]);
    let link = invitation
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .unwrap_or_else(|| panic!("no invitation link:\n{invitation}"))
        .to_owned();
    run(&home, &member_credential, &["join", &link, "--name", "Eve"]);

    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));

    // The Chat the listing says this caller has with the Bot.
    let viewer_chat = |listing: &str| -> String {
        listing
            .lines()
            .find(|line| line.split_whitespace().nth(1) == Some("Scout"))
            .and_then(|line| line.rsplit("chat ").next())
            .unwrap_or_else(|| panic!("no Bot Scout in:\n{listing}"))
            .trim()
            .to_owned()
    };

    // A Bot starts with its owner alone, and the owner's listing shows its own
    // Chat. The member sees nothing yet.
    let owned = run(&home, &credential, &["bot", "list"]);
    assert!(owned.contains("owner only"), "{owned}");
    assert_ne!(viewer_chat(&owned), "-", "{owned}");
    assert!(
        !run(&home, &member_credential, &["bot", "list"]).contains("Scout"),
        "the Bot is its owner's alone"
    );
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("sharing: owner only"), "{shown}");
    assert!(shown.contains("full access: off"), "{shown}");
    let access = run(&home, &credential, &["bot", "access", &bot]);
    assert!(access.contains("full access: off"), "{access}");

    // A name no User holds names nobody.
    let refused = cli(
        &home,
        &credential,
        &["bot", "share", &bot, "--user", "Nobody"],
    );
    assert!(!refused.status.success(), "an unknown name is refused");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("no User is named Nobody"),
        "stderr: {stderr}"
    );

    // Naming a User reads a display name, and the member's listing names it.
    // The member has no Chat of its own yet, so its column is `-`.
    let named = run(&home, &credential, &["bot", "share", &bot, "--user", "Eve"]);
    assert!(
        named.contains(&format!("Sharing {bot} (Scout): Eve")),
        "{named}"
    );
    let member_list = run(&home, &member_credential, &["bot", "list"]);
    assert!(member_list.contains("Eve"), "{member_list}");
    assert_eq!(viewer_chat(&member_list), "-", "{member_list}");
    let member_show = run(&home, &member_credential, &["bot", "show", &bot]);
    assert!(member_show.contains("sharing: Eve"), "{member_show}");
    assert!(member_show.contains("Chat: -"), "{member_show}");
    // The member never reads the owner's file access as fact.
    assert!(
        member_show.contains("file access: the owner's"),
        "{member_show}"
    );
    assert!(!member_show.contains("full access:"), "{member_show}");
    let member_access = run(&home, &member_credential, &["bot", "access", &bot]);
    assert!(
        member_access.contains("file access: the owner's"),
        "{member_access}"
    );
    assert!(!member_access.contains("full access:"), "{member_access}");

    // The member writes to the Bot, which opens a Chat of its own: it is not
    // the owner's.
    script.say("Hello from the member.");
    let sent = run(
        &home,
        &member_credential,
        &["chat", "send", "--bot", &bot, "hello"],
    );
    assert!(sent.contains("Hello from the member."), "{sent}");
    let opened = run(&home, &member_credential, &["bot", "list"]);
    assert_ne!(viewer_chat(&opened), "-", "{opened}");
    assert_ne!(viewer_chat(&opened), viewer_chat(&owned), "{opened}");

    // The member reads the Bot's memory, which answers for an allowed User.
    let memory = run(&home, &member_credential, &["bot", "memory", &bot]);
    assert!(memory.contains("No memory entries."), "{memory}");

    // Only the owner changes the sharing.
    let refused = cli(
        &home,
        &member_credential,
        &["bot", "share", &bot, "--everyone"],
    );
    assert!(!refused.status.success(), "a member shares no Bot");
    assert!(
        run(&home, &credential, &["bot", "show", &bot]).contains("sharing: Eve"),
        "the refused share changed nothing"
    );

    // A share names one sharing: both options, or neither, are refused.
    for arguments in [
        vec!["bot", "share", &bot, "--everyone", "--user", "Eve"],
        vec!["bot", "share", &bot],
    ] {
        let refused = cli(&home, &credential, &arguments);
        assert!(!refused.status.success(), "{arguments:?} must be refused");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(stderr.contains("--everyone"), "stderr: {stderr}");
    }

    // Taking the named User out leaves the owner alone, and the member loses
    // the Bot and its memory.
    let unshared = run(
        &home,
        &credential,
        &["bot", "unshare", &bot, "--user", "Eve"],
    );
    assert!(
        unshared.contains(&format!("Sharing {bot} (Scout): owner only")),
        "{unshared}"
    );
    assert!(
        !run(&home, &member_credential, &["bot", "list"]).contains("Scout"),
        "the member no longer sees the Bot"
    );
    for arguments in [
        vec!["chat", "send", "--bot", &bot, "hello"],
        vec!["bot", "memory", &bot],
    ] {
        let refused = cli(&home, &member_credential, &arguments);
        assert!(!refused.status.success(), "{arguments:?} must be refused");
    }

    // Everyone shares with the whole Space. The member's Chat comes back with
    // the access, and a share that repeats is the same answer.
    let everyone = run(&home, &credential, &["bot", "share", &bot, "--everyone"]);
    assert!(
        everyone.contains(&format!("Sharing {bot} (Scout): everyone")),
        "{everyone}"
    );
    assert!(
        run(&home, &credential, &["bot", "list"]).contains("everyone"),
        "the listing shows the sharing"
    );
    let returned = run(&home, &member_credential, &["bot", "list"]);
    assert_eq!(viewer_chat(&returned), viewer_chat(&opened), "{returned}");
    let again = run(&home, &credential, &["bot", "share", &bot, "--everyone"]);
    assert_eq!(again, everyone, "a repeated share is idempotent");

    // An `everyone` list has no named User to take out, so unshare refuses it
    // instead of quietly putting the Bot back to its owner alone.
    let refused = cli(
        &home,
        &credential,
        &["bot", "unshare", &bot, "--user", "Eve"],
    );
    assert!(!refused.status.success(), "an everyone list has no names");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("shared with everyone"), "stderr: {stderr}");
    assert!(
        run(&home, &member_credential, &["bot", "list"]).contains("Scout"),
        "the refusal changed nothing"
    );

    // Without a `--user` the Bot goes back to its owner alone.
    let reset = run(&home, &credential, &["bot", "unshare", &bot]);
    assert!(
        reset.contains(&format!("Sharing {bot} (Scout): owner only")),
        "{reset}"
    );
    assert!(
        !run(&home, &member_credential, &["bot", "list"]).contains("Scout"),
        "the Bot is its owner's alone again"
    );

    provider_task.abort();
    drop(server);
}

/// Waits until `approval list` shows an approval for one run, and returns it.
fn wait_for_approval_of_run(home: &Path, credential: &Path, run_id: &str) -> String {
    let mut found = String::new();
    wait_until("the run to ask for another approval", || {
        let listed = run(home, credential, &["approval", "list"]);
        let approval = listed.lines().find_map(|line| {
            let mut fields = line.split_whitespace();
            let approval = fields.next()?;
            (fields.next() == Some(run_id)).then(|| approval.to_owned())
        });
        found = approval.unwrap_or_default();
        !found.is_empty()
    });

    found
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runs_access_is_fixed_when_it_starts() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-pinned-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch directory outside /tmp");
    // The writes land in a folder of their own: the fixture's directory holds
    // the hidden session directory, and a grant may not contain a hidden path.
    let outside_directory = tempfile::Builder::new()
        .prefix("neha-e2e-pinned-folder-")
        .tempdir_in("/var/tmp")
        .expect("a writable scratch folder outside /tmp");
    let outside = outside_directory.path().join("outside.txt");
    let outside_again = outside_directory.path().join("outside-again.txt");
    let outside_next = outside_directory.path().join("outside-next.txt");
    let computer = bare_local_computer(directory, &base);

    // The run asks twice: the first write is allowed once, and the second is
    // another card while the run's access stays the one it began with.
    script.call(
        "write_file",
        serde_json::json!({"path": outside.to_string_lossy(), "content": "one"}),
    );
    script.call(
        "write_file",
        serde_json::json!({"path": outside_again.to_string_lossy(), "content": "two"}),
    );
    script.say("Both writes are done.");
    // The next run starts after the access changed.
    script.call(
        "write_file",
        serde_json::json!({"path": outside_next.to_string_lossy(), "content": "three"}),
    );
    script.say("The next run ran with full access.");

    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "write twice"],
    );
    let (run_id, first_approval) = waiting_run(&sent);

    // The owner turns full access on while the run waits on the first card.
    let full = run(
        &computer.home,
        &computer.credential,
        &["bot", "full-access", &computer.bot, "on", "--yes"],
    );
    assert!(full.contains("full access: on"), "{full}");
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &first_approval],
    );
    wait_until("the allowed write to land", || outside.exists());
    assert_eq!(std::fs::read_to_string(&outside).unwrap(), "one");

    // The pinned access still fences the run, so the second write asks again
    // although the Bot's current access is full.
    let second_approval = wait_for_approval_of_run(&computer.home, &computer.credential, &run_id);
    let card = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &second_approval],
    );
    assert!(
        card.contains("grant"),
        "the run's pinned access asks for the folder:\n{card}"
    );
    assert!(
        card.contains(outside_again.to_str().unwrap()),
        "the card names the second write:\n{card}"
    );
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &second_approval],
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert!(
        shown.contains("Both writes are done") || shown.contains("  reply "),
        "{shown}"
    );
    wait_until("the second allowed write to land", || {
        outside_again.exists()
    });
    assert_eq!(std::fs::read_to_string(&outside_again).unwrap(), "two");

    // A run that starts after the change uses full access: no card again.
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "write once more"],
    );
    assert!(
        !sent.contains("is waiting for approval"),
        "the next run starts with the new access:\n{sent}"
    );
    assert!(
        sent.contains("The next run ran with full access."),
        "{sent}"
    );
    wait_until("the next run's write to land", || outside_next.exists());
    assert_eq!(std::fs::read_to_string(&outside_next).unwrap(), "three");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_runs_directory_is_shown_normalized_and_cannot_climb() {
    if !local_computer_ready() {
        return;
    }
    // A run directory is a Local Computer's write root; a Hosted Computer
    // works only in its Workspace and refuses one (covered by the Hosted run
    // tests), so this run names the Local Computer.
    let (base, provider_task) = fake_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-cwd-")
        .tempdir_in("/var/tmp")
        .expect("the run-directory test needs a writable /var/tmp outside /tmp");
    let computer = bare_local_computer(directory, &base);
    let home = computer.home.clone();
    let credential = computer.credential.clone();
    let chat = computer.chat.clone();

    // A directory that climbs with `..` or is not absolute is refused where
    // the run is made, not recorded and handed to the Computer.
    for refused in ["/var/tmp/../etc", "relative/dir"] {
        let output = cli(
            &home,
            &credential,
            &["chat", "send", "--cwd", refused, "where"],
        );
        assert!(!output.status.success(), "accepted {refused}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("`..`") || stderr.contains("absolute"),
            "{refused}: stderr: {stderr}"
        );
    }

    // The accepted directory is shown in the one form the Space recorded.
    let sent = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat,
            "--cwd",
            "/var//tmp/./run",
            "where",
        ],
    );
    assert!(
        sent.contains("  cwd /var/tmp/run"),
        "the send shows the granted directory:\n{sent}"
    );
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(
        shown.contains("  cwd /var/tmp/run"),
        "run show names the granted directory:\n{shown}"
    );

    // The CLI validates this spelling but sends it raw. The Space folds the
    // trailing `/.` once and keeps the component's trailing space.
    let spaced_spelling = "/var/tmp/neha-cwd-logs /.";
    let spaced = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat,
            "--cwd",
            spaced_spelling,
            "where",
        ],
    );
    assert!(
        spaced.contains("  cwd /var/tmp/neha-cwd-logs "),
        "the send keeps the trailing-space directory:\n{spaced}"
    );
    let spaced_run = first_word(&field(&spaced, "run "));
    let shown = run(&home, &credential, &["run", "show", &spaced_run]);
    assert!(
        shown.contains("  cwd /var/tmp/neha-cwd-logs "),
        "run show keeps the same directory:\n{shown}"
    );

    drop(computer);
    provider_task.abort();
}

#[test]
fn a_tty_confirms_full_access_before_it_turns_on() {
    if !tty_available() {
        eprintln!("skipping the TTY confirmation test: script(1) is not available");
        return;
    }
    if !local_computer_ready() {
        return;
    }
    // Full access belongs to a Local Computer: a new Bot defaults to Hosted,
    // which has only its Workspace and refuses the change. The provider is
    // never called here.
    let directory = tempfile::tempdir().unwrap();
    let computer = bare_local_computer(directory, "http://127.0.0.1:1");
    let home = computer.home.clone();
    let credential = computer.credential.clone();
    let bot = computer.bot.clone();

    // The risk comes before the question, and anything but yes refuses.
    let mut tty = TtyCli::spawn(&home, &credential, &["bot", "full-access", &bot, "on"]);
    let risk = tty.expect_containing("no sandbox");
    assert!(risk.contains("reads and writes"), "{risk}");
    let directory_line = tty.expect_containing("~/.config/neha");
    assert!(
        directory_line.contains("configuration directory"),
        "{directory_line}"
    );
    tty.expect_containing("saved pairing");
    // The question ends without a newline, so it is read with the answer.
    tty.answer("no");
    let (ok, output) = tty.finish();
    assert!(!ok, "a refused confirmation must fail:\n{output}");
    assert!(output.contains("Type yes to confirm"), "{output}");
    assert!(
        output.contains(&bot),
        "the question names the Bot:\n{output}"
    );
    assert!(output.contains("answer yes"), "{output}");
    let access = run(&home, &credential, &["bot", "access", &bot]);
    assert!(access.contains("full access: off"), "{access}");

    // Answering yes turns it on.
    let mut tty = TtyCli::spawn(&home, &credential, &["bot", "full-access", &bot, "on"]);
    tty.expect_containing("saved pairing");
    tty.answer("yes");
    let (ok, output) = tty.finish();
    assert!(ok, "the confirmed command must finish:\n{output}");
    assert!(output.contains("Type yes to confirm"), "{output}");
    assert!(output.contains("full access: on"), "{output}");
    let access = run(&home, &credential, &["bot", "access", &bot]);
    assert!(access.contains("full access: on"), "{access}");

    drop(computer);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_runs_on_a_local_computer() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    // The scratch space sits outside `/tmp`, so the sandbox's fresh `/tmp`
    // cannot mask a configuration directory its hidden-root mounts failed to
    // hide: the shell assertion below is about the hidden root itself.
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-local-")
        .tempdir_in("/var/tmp")
        .expect("the credential test needs a writable /var/tmp outside /tmp");
    let computer = local_computer(directory, &base, &script);
    // A shell in the Bot's folder writes a file there; another command reads a
    // path outside the folder, as the machine's user can.
    script.call(
        "shell",
        serde_json::json!({"command": "pwd; echo hi > a.txt"}),
    );
    script.say("The work ran in my own folder.");
    script.call("shell", serde_json::json!({"command": "cat /etc/hostname"}));
    script.say("I read the whole machine.");
    let folder = computer.workspace.join(&computer.bot);

    // Pairing without a code admitted this machine as a Local Computer.
    assert!(
        computer.paired.contains(&format!(
            "Paired Computer {} with {}.",
            computer.computer, computer.url
        )),
        "{}",
        computer.paired
    );
    // The Bot was created on the paired Local Computer by default, and its
    // folder sits under the machine user's default Workspace root.
    assert_eq!(field(&computer.created, "Computer:"), computer.computer);
    assert_eq!(
        computer.workspace,
        std::fs::canonicalize(computer.machine.workspace_root()).unwrap(),
        "the Local Workspace root defaults to $HOME/.neha/workspaces"
    );
    let shown = run(
        &computer.home,
        &computer.credential,
        &["bot", "show", &computer.bot],
    );
    assert!(
        shown.contains(&format!(
            "Computer: {} (Local, online: true)",
            computer.computer
        )),
        "{shown}"
    );
    assert!(
        !shown.contains("Workspace:"),
        "a Local Computer records no workspace path:\n{shown}"
    );

    // A relative path names the Bot's own folder: that is its working
    // directory and the file lands in its folder on the machine.
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "where do you work?",
        ],
    );
    assert!(sent.contains("The work ran in my own folder."), "{sent}");
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.contains(folder.to_str().unwrap()),
        "the shell must run in the Bot's folder:\n{shown}"
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("a.txt")).unwrap(),
        "hi\n",
        "a relative write must land in the Bot's folder on the machine"
    );

    // Reading the whole machine is allowed: `cat /etc/hostname` prints the
    // machine's own hostname, not one the sandbox made up.
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "cat /etc/hostname",
        ],
    );
    assert!(sent.contains("I read the whole machine."), "{sent}");
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    let hostname = std::fs::read_to_string("/etc/hostname").expect("this machine has a hostname");
    assert!(
        shown.contains(hostname.trim()),
        "a Bot must read outside its folder:\n{shown}"
    );

    // The channel credential in the Computer's configuration directory is out
    // of the Bot's reach, through the file tools and through the sandbox.
    let config_path = computer.machine.config_path();
    let config: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&config_path).unwrap()).unwrap();
    let token = config["token"].as_str().expect("the config holds a token");
    assert!(!token.is_empty(), "the daemon stores its channel token");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&config_path)
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o777,
            0o600,
            "the config is private to the machine user"
        );
    }
    script.call(
        "read_file",
        serde_json::json!({"path": config_path.to_str().unwrap()}),
    );
    script.call(
        "shell",
        serde_json::json!({"command": format!("cat {}", config_path.display())}),
    );
    script.say("The configuration is out of reach.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "read the config"],
    );
    assert!(
        sent.contains("The configuration is out of reach."),
        "{sent}"
    );
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.contains("the path is hidden from this Computer"),
        "the file tool must refuse the configuration directory:\n{shown}"
    );
    assert!(
        shown.contains("read_file (failed)"),
        "the file tool read must fail:\n{shown}"
    );
    assert!(
        shown.contains("shell (failed)"),
        "the sandbox must not show the configuration directory:\n{shown}"
    );
    assert!(
        !shown.contains(token),
        "the channel credential must never reach the model:\n{shown}"
    );
    // The host file is still there, private to the machine user.
    assert!(config_path.is_file(), "the config stays on the host");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_computer_pairs_without_a_code_and_takes_a_bot_on_it() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);

    // Pairing is zero-code: it printed the Computer it admitted, saved the
    // configuration privately, and spent the Space's one-use ticket.
    assert!(
        computer.paired.contains(&format!(
            "Paired Computer {} with {}.",
            computer.computer, computer.url
        )),
        "{}",
        computer.paired
    );
    assert!(
        !computer.paired.contains("Pairing code:"),
        "zero-code pairing prints no code: {}",
        computer.paired
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(computer.machine.config_path())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(
            mode & 0o777,
            0o600,
            "the saved pairing is private to the machine user"
        );
    }
    assert!(
        space_tickets(&computer.home).is_empty(),
        "pairing spends the Space's one-use ticket"
    );

    // An explicit Local Computer lands the Bot on the paired Computer, whose
    // listing and `bot show` name it as Local and say where it works.
    assert_eq!(field(&computer.created, "Computer:"), computer.computer);

    // Pairing the machine does not change the default: a Bot created without
    // a Computer still gets its own Hosted one.
    let default = run(
        &computer.home,
        &computer.credential,
        &["bot", "create", "Default"],
    );
    let default_bot = first_word(&field(&default, "Created Bot "));
    assert_ne!(
        field(&default, "Computer:"),
        computer.computer,
        "a paired Local Computer is not the default"
    );
    let shown = run(
        &computer.home,
        &computer.credential,
        &["bot", "show", &default_bot],
    );
    assert!(shown.contains("(Hosted, online: true)"), "{shown}");
    assert!(
        computer.listed.lines().any(|line| {
            line.starts_with(&format!("{}  ", computer.computer))
                && line.contains("  local  ")
                && line.contains("  online  ")
        }),
        "`computer list` shows the Local Computer online: {}",
        computer.listed
    );
    let shown = run(
        &computer.home,
        &computer.credential,
        &["bot", "show", &computer.bot],
    );
    assert!(
        shown.contains(&format!(
            "Computer: {} (Local, online: true)",
            computer.computer
        )),
        "{shown}"
    );
    assert!(
        !shown.contains("Workspace:"),
        "a Local Computer records no workspace path:\n{shown}"
    );

    // A relative write lands in the Bot's folder under the default Workspace
    // root: `$HOME/.neha/workspaces/<bot-id>`.
    let folder = computer.workspace.join(&computer.bot);
    script.call(
        "shell",
        serde_json::json!({"command": "pwd; echo hi > a.txt"}),
    );
    script.say("I work under the default Workspace root.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "where do you work?",
        ],
    );
    assert!(
        sent.contains("I work under the default Workspace root."),
        "{sent}"
    );
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.contains(folder.to_str().unwrap()),
        "the shell runs in the default Bot folder:\n{shown}"
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("a.txt")).unwrap(),
        "hi\n",
        "the write lands in {}",
        folder.display()
    );
    assert_eq!(
        computer.workspace,
        computer.machine.user_home.join(".neha").join("workspaces"),
        "the default Workspace root is $HOME/.neha/workspaces"
    );

    drop(computer);
    provider_task.abort();
}

#[test]
fn a_workspace_inside_a_computers_configuration_directory_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(directory.path(), &directory.path().join("machine"));
    let inside = machine.computer_home.join("workspace");
    let output = computer_command(
        &machine,
        &directory.path().join("session").join("credential.json"),
        &[
            "computer",
            "pair",
            "--yes",
            "--workspace",
            inside.to_str().unwrap(),
        ],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "pairing with a workspace in the config directory must fail:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        !stdout.contains("Paired Computer"),
        "pairing must fail before it saves anything:\n{stdout}"
    );
    assert!(
        stderr.contains("is inside the Computer's configuration directory"),
        "stderr: {stderr}"
    );
}

#[test]
fn a_saved_workspace_inside_the_configuration_directory_is_refused_at_start() {
    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(directory.path(), &directory.path().join("machine"));
    std::fs::create_dir_all(&machine.computer_home).unwrap();
    // A saved pairing that names a workspace inside the configuration
    // directory must refuse to serve today.
    std::fs::write(
        machine.config_path(),
        serde_json::json!({
            "space_url": "http://127.0.0.1:1",
            "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
            "token": "machine-token",
            "workspace": machine.computer_home.join("workspace"),
        })
        .to_string(),
    )
    .unwrap();
    let output = computer_command(
        &machine,
        &directory.path().join("session").join("credential.json"),
        &["computer", "run"],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);

    assert!(
        !output.status.success(),
        "serving a saved config must fail:\nstdout: {stdout}\nstderr: {stderr}"
    );
    assert!(
        !stdout.contains("is running for"),
        "the daemon must not connect:\n{stdout}"
    );
    assert!(
        stderr.contains("is inside the Computer's configuration directory"),
        "stderr: {stderr}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_on_a_local_computer_writes_only_its_own_folder() {
    if !local_computer_ready() {
        return;
    }
    // The workspace sits outside `/tmp`: the sandbox gets a fresh `/tmp`, so
    // a relative escape has to reach this host folder for the OS to refuse it.
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-fence-")
        .tempdir_in("/var/tmp")
        .expect("the fence test needs a writable /var/tmp outside /tmp");
    let (base, script, provider_task) = scripted_provider().await;
    let computer = local_computer(directory, &base, &script);
    script.call(
        "shell",
        serde_json::json!({"command": "echo bad > ../escaped.txt"}),
    );
    script.call(
        "write_file",
        serde_json::json!({"path": "../escaped.txt", "content": "bad"}),
    );
    script.call(
        "write_file",
        serde_json::json!({"path": "inside.txt", "content": "inside"}),
    );
    script.say("Done trying.");
    let folder = computer.workspace.join(&computer.bot);
    let escaped = computer.workspace.join("escaped.txt");

    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "try to write outside",
        ],
    );
    assert!(sent.contains("Done trying."), "{sent}");
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.contains("shell (failed)"),
        "a shell write outside the Bot's folder must fail:\n{shown}"
    );
    assert!(
        shown.contains("write_file (failed)"),
        "a file write outside the Bot's folder must fail:\n{shown}"
    );
    assert!(
        shown.contains("write_file (succeeded)"),
        "a file write inside the Bot's folder must succeed:\n{shown}"
    );
    assert!(
        !escaped.exists(),
        "a refused write must not reach the machine: {}",
        escaped.display()
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("inside.txt")).unwrap(),
        "inside",
        "the write inside the Bot's folder must reach the machine"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_message_waits_while_a_local_computer_is_offline() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let mut computer = local_computer(directory, &base, &script);

    // The daemon stops, and the Space shows the Computer offline.
    computer.daemon.kill();
    wait_for_computer_offline(&computer.home, &computer.credential, &computer.computer);

    // A Message to a Bot on the offline Computer stays queued, and the command
    // keeps waiting instead of failing.
    script.say("Yes, I am back.");
    let (mut send, lines, _) = spawn_cli(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "are you there?"],
    );
    let mut output = String::new();
    read_until(&lines, &mut output, "queued (position 1)");
    assert!(
        send.try_wait().unwrap().is_none(),
        "the send must keep waiting on the queued run:\n{output}"
    );

    // Starting the daemon again reconnects the Computer, and the run goes.
    let mut restarted = ComputerDaemon::spawn(
        &computer.machine,
        &computer.credential,
        &[
            "computer",
            "run",
            "--workspace",
            computer.workspace.to_str().unwrap(),
        ],
    );
    restarted.expect_line(&format!(
        "Computer {} is running for {}.",
        computer.computer, computer.url
    ));
    restarted.expect_line(&format!("Workspace root: {}", computer.workspace.display()));
    let (ok, output) = finish(send, lines, output);
    assert!(
        ok,
        "the queued send must finish once the Computer is back:\n{output}"
    );
    assert!(output.contains("Yes, I am back."), "{output}");
    wait_for_computer_online(&computer.home, &computer.credential, &computer.computer);

    drop(restarted);
    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_run_fails_when_its_computer_leaves() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let mut computer = local_computer(directory, &base, &script);
    // The first reply asks for a slow shell; the second reply is only wanted
    // if the run wrongly went on after the Computer left.
    script.call("shell", serde_json::json!({"command": "sleep 2"}));
    script.say("The slow command finished.");

    let (send, stdout, stderr) = spawn_cli(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--follow",
            "--chat",
            &computer.chat,
            "run the slow command",
        ],
    );
    let output = String::new();
    let mut error = String::new();
    // `--follow` prints an action as running while its result is still owed:
    // that is the moment the shell is in flight on the daemon.
    read_until_matching(&stderr, &mut error, "the shell action to start", |line| {
        line.contains("action shell (step 1): running")
    });

    // The machine leaves while its shell is still running.
    computer.daemon.kill();
    read_until_matching(
        &stderr,
        &mut error,
        "the run to report the lost Computer",
        |line| line.contains("I lost my Computer before the action returned."),
    );
    let (ok, output) = finish(send, stdout, output);
    assert!(
        !ok,
        "the run must fail when its Computer leaves:\nstdout: {output}\nstderr: {error}"
    );
    let run_id = first_word(&field(&output, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown
            .lines()
            .next()
            .unwrap_or_default()
            .ends_with(": failed"),
        "a run whose action result never returned must fail:\n{shown}"
    );
    assert!(
        shown.contains("shell (unknown)"),
        "the action whose result never returned must be unknown:\n{shown}"
    );
    assert!(
        !shown.contains("step 2"),
        "the Model must not be asked again after the Computer left:\n{shown}"
    );

    // The Chat says what happened, and the Model's unused second reply never
    // reaches the User.
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    let last = read.lines().last().expect("the Chat has a last Message");
    let (_, text) = last
        .split_once("Bot: ")
        .expect("the last Message is the Bot's");
    assert_eq!(
        text, "I lost my Computer before the action returned.",
        "{read}"
    );
    assert!(
        !read.contains("The slow command finished."),
        "the Model's next reply must never be used:\n{read}"
    );
    wait_for_computer_offline(&computer.home, &computer.credential, &computer.computer);

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_offline_local_computer_does_not_block_another_bot() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let mut computer = local_computer(directory, &base, &script);
    script.say("The hosted Bot answered.");

    // A second Bot works on a Hosted Computer inside the Space.
    let created = run(
        &computer.home,
        &computer.credential,
        &["bot", "create", "Helper", "--computer", "hosted"],
    );
    let helper_chat = field(&created, "Chat:");

    // The Local Computer leaves, so its Bot's Message waits in the record.
    computer.daemon.kill();
    wait_for_computer_offline(&computer.home, &computer.credential, &computer.computer);
    let (mut waiting, stdout, _stderr) = spawn_cli(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "are you there?"],
    );
    let mut output = String::new();
    read_until(&stdout, &mut output, "queued (position 1)");

    // The unrelated Hosted Bot still answers while that run waits.
    let answered = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &helper_chat, "are you free?"],
    );
    assert!(answered.contains("The hosted Bot answered."), "{answered}");
    assert!(
        waiting.try_wait().unwrap().is_none(),
        "the queued send must still wait behind the offline Computer:\n{output}"
    );

    let _ = waiting.kill();
    let _ = waiting.wait();
    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_local_computers_messages_queue_in_order() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);
    // Each Run holds its reply open: the second and third Messages queue
    // behind the working Run in order.
    script.hold("First reply.");
    script.hold("Second reply.");
    script.hold("Third reply.");
    // The fixture's first use made two requests; the working Run's request is
    // the next one.
    let fixture_requests = script.requests();

    let (first, first_lines, _stderr) = spawn_cli(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "first"],
    );
    let mut first_output = String::new();
    read_until(&first_lines, &mut first_output, "running");
    // `running` only says the Run's start is recorded. Wait until it has asked
    // the Provider so the held reply is in flight.
    wait_until("the first run to ask the Provider", || {
        script.requests() > fixture_requests
    });
    // The second Message queues behind the working Run, which keeps its reply.
    let (second, second_lines, _stderr) = spawn_cli(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--queue",
            "--chat",
            &computer.chat,
            "second",
        ],
    );
    let mut second_output = String::new();
    read_until(&second_lines, &mut second_output, "queued (position 2)");
    // The third Message joins the queue behind the second.
    let (mut third, third_lines, _stderr) = spawn_cli(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--queue", "--chat", &computer.chat, "third"],
    );
    let mut third_output = String::new();
    read_until(&third_lines, &mut third_output, "queued (position 3)");

    // The first Run's held reply lands; the second starts with the third queued.
    script.release();
    read_until(&first_lines, &mut first_output, "First reply.");
    read_until(&second_lines, &mut second_output, "running");
    assert!(
        third.try_wait().unwrap().is_none(),
        "the third send must still wait behind the second:\n{third_output}"
    );
    // The second Run answers, and the third starts and answers.
    script.release();
    read_until(&third_lines, &mut third_output, "running");
    script.release();

    let (first_ok, first_output) = finish(first, first_lines, first_output);
    let (second_ok, second_output) = finish(second, second_lines, second_output);
    let (third_ok, third_output) = finish(third, third_lines, third_output);
    assert!(first_ok, "the first send failed:\n{first_output}");
    assert!(second_ok, "the second send failed:\n{second_output}");
    assert!(third_ok, "the third send failed:\n{third_output}");

    // Every Run keeps its own reply; queued Messages run in their send order.
    assert!(first_output.contains("First reply."), "{first_output}");
    assert!(second_output.contains("Second reply."), "{second_output}");
    assert!(third_output.contains("Third reply."), "{third_output}");

    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    let replies: Vec<&str> = read
        .lines()
        .filter(|line| line.contains("] Bot: "))
        .collect();
    assert_eq!(replies.len(), 4, "{read}");
    assert!(
        replies[0].ends_with("Bot: The first use is approved."),
        "{read}"
    );
    assert!(replies[1].ends_with("Bot: First reply."), "{read}");
    assert!(replies[2].ends_with("Bot: Second reply."), "{read}");
    assert!(replies[3].ends_with("Bot: Third reply."), "{read}");

    let first_shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &first_word(&field(&first_output, "run "))],
    );
    assert!(
        first_shown.starts_with("Run ") && first_shown.contains(": succeeded"),
        "{first_shown}"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_moves_to_another_local_computer() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, url) = space_with_admin(directory.path(), Some(&base));

    // Two machines pair into the same Space. Each has its own user home,
    // configuration directory, and default Workspace root.
    let a = pair_computer(&home, &credential, &url, &directory.path().join("a"));
    let b_workspace = directory.path().join("b").join("workspace");
    let b = pair_computer_to(
        &home,
        &credential,
        &url,
        &directory.path().join("b"),
        Some(&b_workspace),
    );
    assert_ne!(
        a.workspace, b.workspace,
        "the two machines keep separate folders"
    );
    assert_eq!(
        b.workspace,
        std::fs::canonicalize(&b_workspace).unwrap(),
        "`--workspace` overrides the default Workspace root"
    );

    // The Bot starts on Computer A and writes a working file in its folder.
    let created = run(
        &home,
        &credential,
        &["bot", "create", "Scout", "--computer", &a.computer],
    );
    let bot = first_word(&field(&created, "Created Bot "));
    let chat = field(&created, "Chat:");
    approve_first_use(&home, &credential, &chat, &script);
    let a_folder = a.workspace.join(&bot);
    script.call(
        "shell",
        serde_json::json!({"command": "echo old > old.txt; pwd"}),
    );
    script.say("I wrote old.txt on A.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "work on A"],
    );
    assert!(sent.contains("I wrote old.txt on A."), "{sent}");
    assert_eq!(
        std::fs::read_to_string(a_folder.join("old.txt")).unwrap(),
        "old\n",
        "the working file is written in A's Bot folder"
    );
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(
        shown.contains(a_folder.to_str().unwrap()),
        "the first run works in A's folder:\n{shown}"
    );
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("Computer: {} (Local, online: true)", a.computer)),
        "{shown}"
    );

    // The User moves the Bot from A to B.
    let moved = run(
        &home,
        &credential,
        &["bot", "move", &bot, "--computer", &b.computer],
    );
    assert!(
        moved.contains(&format!(
            "now works on Computer {} (local, online: true)",
            b.computer
        )),
        "{moved}"
    );
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("Computer: {} (Local, online: true)", b.computer)),
        "`bot show` reports the new Computer:\n{shown}"
    );
    assert!(
        !shown.contains("Workspace:"),
        "a Local Computer records no workspace path:\n{shown}"
    );

    // The first use counts per (Bot, acting User, Computer): Computer B asks
    // on its first action, even though Computer A was already approved.
    approve_first_use(&home, &credential, &chat, &script);

    // The next Message runs in B's fresh folder: the working file stayed on A.
    let b_folder = b.workspace.join(&bot);
    script.call("shell", serde_json::json!({"command": "pwd; cat old.txt"}));
    script.say("I am on B.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "work on B"],
    );
    assert!(sent.contains("I am on B."), "{sent}");
    assert!(
        b_folder.is_dir(),
        "the Bot's folder on B is created by its first action"
    );
    assert!(
        !b_folder.join("old.txt").exists(),
        "a working file does not travel with the Bot"
    );
    assert_eq!(
        std::fs::read_to_string(a_folder.join("old.txt")).unwrap(),
        "old\n",
        "A keeps the working file the Bot left there"
    );
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(
        shown.contains(b_folder.to_str().unwrap()),
        "the second run works in B's folder:\n{shown}"
    );
    assert!(
        shown.contains("shell (failed)"),
        "`cat old.txt` in B's folder must fail:\n{shown}"
    );

    // The Chat keeps the whole conversation across the move.
    let read = run(&home, &credential, &["chat", "read", &chat]);
    assert!(read.contains("Bot: I wrote old.txt on A."), "{read}");
    assert!(read.contains("Bot: I am on B."), "{read}");

    // Restarting the Space replays the move: the Bot is still on B, and the
    // next Message still runs there.
    let port = space_port(&url);
    drop(server);
    let (server, new_url, _) = serve_on(&home, port);
    assert_eq!(
        new_url, url,
        "the Space restarts on the address its Computers saved"
    );
    std::fs::remove_file(&credential).unwrap();
    run(
        &home,
        &credential,
        &["login", "--name", "Ada", "--server", &new_url],
    );
    wait_for_computer_online(&home, &credential, &b.computer);
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("Computer: {} (Local, online: true)", b.computer)),
        "a restart replays the move:\n{shown}"
    );

    script.call("shell", serde_json::json!({"command": "pwd"}));
    script.say("B still holds my Computer.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "after the restart"],
    );
    assert!(sent.contains("B still holds my Computer."), "{sent}");
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(
        shown.contains(b_folder.to_str().unwrap()),
        "after a restart the Bot still runs on B:\n{shown}"
    );
    assert_eq!(
        std::fs::read_to_string(a_folder.join("old.txt")).unwrap(),
        "old\n",
        "A's working file survives the move and the restart"
    );

    // Moving back to A is a record event like any other.
    let moved = run(
        &home,
        &credential,
        &["bot", "move", &bot, "--computer", &a.computer],
    );
    assert!(
        moved.contains(&format!(
            "now works on Computer {} (local, online: true)",
            a.computer
        )),
        "{moved}"
    );
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("Computer: {} (Local, online: true)", a.computer)),
        "{shown}"
    );

    // Stop the machines before the Space, so teardown prints no channel errors.
    drop(b.daemon);
    drop(a.daemon);
    drop(server);
    provider_task.abort();
}

#[test]
fn a_move_to_an_unknown_or_same_computer_is_refused() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    // With no Local Computer paired, a Bot created without one is Hosted.
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));
    let hosted = field(&created, "Computer:");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("Computer: {hosted} (Hosted, online: true)")),
        "a Bot without a Local Computer is Hosted:\n{shown}"
    );

    // A Computer this User does not own, or one that never existed, is refused.
    let unknown = neha::id::Id::new().to_string();
    let refused = cli(
        &home,
        &credential,
        &["bot", "move", &bot, "--computer", &unknown],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("no such Computer"), "stderr: {stderr}");

    // A Bot cannot move to the Computer it already uses.
    let refused = cli(
        &home,
        &credential,
        &["bot", "move", &bot, "--computer", &hosted],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("already works on that Computer"),
        "stderr: {stderr}"
    );

    // A refused move leaves the Bot where it was.
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("Computer: {hosted} (Hosted, online: true)")),
        "a refused move must not move the Bot:\n{shown}"
    );

    drop(server);
}

#[test]
fn a_user_creates_and_shares_a_hosted_computer() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);

    let created = run(
        &home,
        &credential,
        &["computer", "create", "--name", "Build Box"],
    );
    let computer = first_word(&field(&created, "Created Computer "));
    assert!(created.contains("Build Box, exclusive"), "{created}");

    let listed = run(&home, &credential, &["computer", "list"]);
    assert!(
        listed
            .lines()
            .any(|line| line.contains("Build Box  hosted  exclusive  ")),
        "{listed}"
    );

    let explicit = run(
        &home,
        &credential,
        &["computer", "create", "--name", "Solo", "--exclusive"],
    );
    assert!(explicit.contains("Solo, exclusive"), "{explicit}");
    let both = cli(
        &home,
        &credential,
        &[
            "computer",
            "create",
            "--name",
            "Contradiction",
            "--shared",
            "--exclusive",
        ],
    );
    assert!(!both.status.success());
    assert!(
        String::from_utf8_lossy(&both.stderr).contains("at most one of --shared or --exclusive"),
        "stderr: {}",
        String::from_utf8_lossy(&both.stderr)
    );

    let updated = run(
        &home,
        &credential,
        &["computer", "update", &computer, "--shared"],
    );
    assert!(updated.contains("is now shared"), "{updated}");
    let listed = run(&home, &credential, &["computer", "list"]);
    assert!(
        listed
            .lines()
            .any(|line| line.contains("Build Box  hosted  shared  ")),
        "{listed}"
    );

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_created_with_computer_hosted_works_in_the_space() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let (base, script, provider_task) = scripted_provider().await;
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );

    // `--computer hosted` is a keyword naming a fresh Hosted Computer.
    let explicit = run(
        &home,
        &credential,
        &["bot", "create", "Other", "--computer", "hosted"],
    );
    let bot = first_word(&field(&explicit, "Created Bot "));
    let chat = field(&explicit, "Chat:");
    let hosted = field(&explicit, "Computer:");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("Computer: {hosted} (Hosted, online: true)")),
        "{shown}"
    );
    let workspace = home.join("workspaces").join(&hosted);
    assert!(
        shown.contains(&format!("Workspace: {}", workspace.display())),
        "a Hosted Computer names its workspace:\n{shown}"
    );
    let listing = run(&home, &credential, &["computer", "list"]);
    assert!(
        listing
            .lines()
            .any(|line| line.starts_with(&format!("{hosted}  Computer  hosted  exclusive  "))),
        "`computer list` shows the Hosted Computer:\n{listing}"
    );

    // A Hosted shell runs in its own minimal rootfs and can call the CLI a
    // Bot skill needs. The workspace is the only place that survives.
    script.call(
        "shell",
        serde_json::json!({"command": "neha --help >/dev/null && printf hosted > hosted.txt"}),
    );
    script.say("I ran the shell on my Hosted Computer.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "run the hosted check", "--chat", &chat],
    );
    assert!(
        sent.contains("I ran the shell on my Hosted Computer."),
        "{sent}"
    );
    let bot_dir = workspace.join(&bot);
    let hosted_file = bot_dir.join("hosted.txt");
    assert_eq!(std::fs::read_to_string(&hosted_file).unwrap(), "hosted");

    let reset = run(&home, &credential, &["computer", "reset", &hosted]);
    assert!(
        reset.contains(&format!("Reset Computer {hosted} (hosted).")),
        "{reset}"
    );
    assert!(!bot_dir.exists(), "reset clears every Bot directory");
    assert!(workspace.is_dir(), "reset keeps the workspace root itself");

    // A Hosted run works only in its Workspace: a named host directory is
    // refused before a Provider request.
    let cwd = cli(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat,
            "--cwd",
            "/tmp",
            "elsewhere",
        ],
    );
    assert!(!cwd.status.success(), "Hosted must refuse a host cwd");
    let stderr = String::from_utf8_lossy(&cwd.stderr);
    assert!(
        stderr.contains("works only in its Workspace"),
        "stderr: {stderr}"
    );

    // Without a Local Computer paired, the default is Hosted as well.
    let fallback = run(&home, &credential, &["bot", "create", "Default"]);
    let fallback_bot = first_word(&field(&fallback, "Created Bot "));
    let fallback_computer = field(&fallback, "Computer:");
    assert_ne!(
        fallback_computer, hosted,
        "every Hosted Bot has its own Computer"
    );
    let shown = run(&home, &credential, &["bot", "show", &fallback_bot]);
    assert!(
        shown.contains(&format!(
            "Computer: {fallback_computer} (Hosted, online: true)"
        )),
        "a Bot without a Local Computer gets a Hosted one:\n{shown}"
    );

    // `--computer local` explains how to get one.
    let refused = cli(
        &home,
        &credential,
        &["bot", "create", "Local", "--computer", "local"],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("there is no Local Computer; run `neha computer pair` on this machine"),
        "stderr: {stderr}"
    );

    provider_task.abort();
    drop(server);
}

#[test]
fn a_hosted_bot_is_refused_when_bubblewrap_is_missing() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve_without_bwrap(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);

    let refused = cli(&home, &credential, &["bot", "create", "Scout"]);
    assert!(!refused.status.success(), "Hosted must not fall back");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("cannot provide an isolated Hosted Computer"),
        "stderr: {stderr}"
    );
    assert!(
        stderr.contains("--computer local"),
        "the error names the alternative: {stderr}"
    );

    drop(server);
}

#[test]
fn an_older_pairing_is_refused_until_the_machine_pairs_again() {
    let directory = tempfile::tempdir().unwrap();
    let machine = MachineEnv::under(directory.path(), &directory.path().join("machine"));
    // An older release saved the pairing beside the user's home; it is not
    // migrated, and the current configuration directory stays empty.
    std::fs::create_dir_all(machine.user_home.join(".neha")).unwrap();
    std::fs::write(
        machine.user_home.join(".neha").join("computer.json"),
        serde_json::json!({
            "space_url": "http://127.0.0.1:1",
            "computer": "01890a5d-ac96-774b-bcce-b302099a8057",
            "token": "machine-token",
            "workspace": machine.user_home.join(".neha").join("workspaces"),
        })
        .to_string(),
    )
    .unwrap();
    let credential = directory.path().join("session").join("credential.json");

    for arguments in [
        vec!["computer", "run"],
        vec!["computer", "pair", "--yes", "--space", "http://127.0.0.1:1"],
    ] {
        let output = computer_command(&machine, &credential, &arguments);
        assert!(
            !output.status.success(),
            "`neha {}` must refuse an older pairing: {}",
            arguments.join(" "),
            String::from_utf8_lossy(&output.stdout)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("an older pairing is at ~/.neha/computer.json"),
            "`neha {}` must name the older pairing: {stderr}",
            arguments.join(" ")
        );
        assert!(
            stderr.contains("`neha computer pair` again"),
            "`neha {}` must say how to replace it: {stderr}",
            arguments.join(" ")
        );
    }
}

#[test]
fn a_local_pairing_uses_the_space_ticket() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, url) = space_with_admin(directory.path(), None);

    // The first machine names the ticket file the Space wrote, and pairing
    // spends it.
    let explicit = MachineEnv::under(&home, &directory.path().join("explicit"));
    let ticket = ticket_path(&home);
    let output = computer_command(
        &explicit,
        &credential,
        &[
            "computer",
            "pair",
            "--yes",
            "--space",
            &url,
            "--ticket-file",
            ticket.to_str().unwrap(),
        ],
    );
    assert!(
        output.status.success(),
        "pairing with an explicit ticket failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Paired Computer "),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(!ticket.is_file(), "pairing spends the ticket file");
    assert!(space_tickets(&home).is_empty(), "no ticket is left waiting");

    // A fresh Space start writes a fresh per-Space ticket, which the CLI finds
    // on its own: zero-code pairing needs no path at all.
    let port = space_port(&url);
    drop(server);
    let (server, restarted, _) = serve_on(&home, port);
    assert_eq!(
        restarted, url,
        "the Space restarts on the address its Computers save"
    );
    let tickets = space_tickets(&home);
    assert_eq!(
        tickets.len(),
        1,
        "a restart writes one ticket under spaces/<space-key>: {tickets:?}"
    );
    let automatic = MachineEnv::under(&home, &directory.path().join("automatic"));
    let output = computer_command(
        &automatic,
        &credential,
        &["computer", "pair", "--yes", "--space", &url],
    );
    assert!(
        output.status.success(),
        "pairing by discovery failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("Paired Computer "),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
    assert!(
        space_tickets(&home).is_empty(),
        "the ticket the CLI found is gone after pairing"
    );

    drop(server);
}

/// A Space and Hosted Bot whose scripted Provider can ask a Question.
struct QuestionBot {
    /// The Space; dropping it stops the Bot's runs.
    _server: SpaceProcess,
    /// The Space home the CLI commands use.
    home: PathBuf,
    /// The signed-in User's saved credential.
    credential: PathBuf,
    /// The User's Chat with the Bot.
    chat: String,
    /// The Bot identifier.
    bot: String,
    /// The Bot's Computer identifier.
    computer: String,
    /// The fake Provider; aborted before the Space stops.
    provider_task: tokio::task::JoinHandle<()>,
    /// Holds the fixture's scratch directory until its processes are gone.
    _directory: tempfile::TempDir,
}

impl Drop for QuestionBot {
    fn drop(&mut self) {
        self.provider_task.abort();
    }
}

async fn question_bot() -> (QuestionBot, Script) {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let chat = field(&created, "Chat:");
    let bot = first_word(&field(&created, "Created Bot "));
    let computer = field(&created, "Computer:");

    (
        QuestionBot {
            _server: server,
            home,
            credential,
            chat,
            bot,
            computer,
            provider_task,
            _directory: directory,
        },
        script,
    )
}

#[tokio::test(flavor = "multi_thread")]
async fn question_list_show_and_option_answer_follow_the_waiting_run() {
    let (bot, script) = question_bot().await;
    let input = serde_json::json!({
        "text": "Which environment should I change?",
        "options": ["Staging", "Production"],
        "detail": "Choose carefully.",
    });
    script.call("ask_user", input);
    script.say("I will change Staging.");

    let sent = run(
        &bot.home,
        &bot.credential,
        &[
            "chat",
            "send",
            "--chat",
            &bot.chat,
            "change the environment",
        ],
    );
    let (run_id, question) = waiting_question(&sent);
    assert!(
        sent.contains(&format!(
            "answer with `neha chat send --chat {} <text>`",
            bot.chat
        )),
        "{sent}"
    );
    assert!(
        sent.contains(&format!("neha question skip {question}")),
        "{sent}"
    );
    let shown = run(&bot.home, &bot.credential, &["run", "show", &run_id]);
    assert!(shown.contains(&format!("  question {question}")), "{shown}");

    let listed = run(&bot.home, &bot.credential, &["question", "list"]);
    assert!(
        listed.contains(&format!("{question}  {run_id}  Scout (")),
        "{listed}"
    );
    assert!(
        listed.contains("Which environment should I change?"),
        "{listed}"
    );
    assert!(listed.contains("1. Staging  2. Production"), "{listed}");
    assert_eq!(
        run(
            &bot.home,
            &bot.credential,
            &["question", "list", "--chat", &bot.chat],
        ),
        listed
    );
    let shown = run(&bot.home, &bot.credential, &["question", "show", &question]);
    assert!(
        shown.starts_with(&format!("Question {question}: waiting")),
        "{shown}"
    );
    assert!(shown.contains(&format!("  run {run_id}")), "{shown}");
    assert!(shown.contains(&format!("  chat {}", bot.chat)), "{shown}");
    assert!(shown.contains("  detail Choose carefully."), "{shown}");
    assert!(shown.contains("  option 1 Staging"), "{shown}");
    assert!(shown.contains("  option 2 Production"), "{shown}");

    let answered = run(
        &bot.home,
        &bot.credential,
        &[
            "question",
            "answer",
            &question,
            "--option",
            "1",
            "Only this account",
        ],
    );
    assert_eq!(
        answered.trim(),
        format!("Answered {question} for run {run_id}.")
    );
    let shown = run(&bot.home, &bot.credential, &["run", "show", &run_id]);
    assert!(
        !shown.starts_with(&format!("Run {run_id}: waiting")),
        "the answer resumes the run:\n{shown}"
    );
    let shown = run(&bot.home, &bot.credential, &["question", "show", &question]);
    assert!(
        shown.starts_with(&format!("Question {question}: answered")),
        "{shown}"
    );
    assert!(
        shown.contains("  answer text Staging\\nOnly this account"),
        "{shown}"
    );
    assert!(
        run(&bot.home, &bot.credential, &["question", "list"])
            .trim()
            .is_empty()
    );
    let read = run(&bot.home, &bot.credential, &["chat", "read", &bot.chat]);
    assert!(read.contains("User: Staging"), "{read}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_text_answer_resumes_the_run() {
    let (bot, script) = question_bot().await;
    script.call(
        "ask_user",
        serde_json::json!({"text": "Which environment?"}),
    );
    script.say("I will use Staging.");
    let sent = run(
        &bot.home,
        &bot.credential,
        &["chat", "send", "--chat", &bot.chat, "choose an environment"],
    );
    let (answered_run, answered_question) = waiting_question(&sent);
    run(
        &bot.home,
        &bot.credential,
        &["question", "answer", &answered_question, "Use Staging"],
    );
    let shown = run(&bot.home, &bot.credential, &["run", "show", &answered_run]);
    assert!(
        !shown.starts_with(&format!("Run {answered_run}: waiting")),
        "the text answer resumes the run:\n{shown}"
    );
    let shown = run(
        &bot.home,
        &bot.credential,
        &["question", "show", &answered_question],
    );
    assert!(
        shown.starts_with(&format!("Question {answered_question}: answered")),
        "{shown}"
    );
    assert!(shown.contains("  answer text Use Staging"), "{shown}");
    let read = run(&bot.home, &bot.credential, &["chat", "read", &bot.chat]);
    assert!(read.contains("User: Use Staging"), "{read}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_question_skip_resumes_the_run_without_a_user_message() {
    let (bot, script) = question_bot().await;
    script.call("ask_user", serde_json::json!({"text": "Continue?"}));
    script.say("I continued without an answer.");
    let sent = run(
        &bot.home,
        &bot.credential,
        &["chat", "send", "--chat", &bot.chat, "continue"],
    );
    let (skipped_run, skipped_question) = waiting_question(&sent);
    let skipped = run(
        &bot.home,
        &bot.credential,
        &["question", "skip", &skipped_question],
    );
    assert_eq!(
        skipped.trim(),
        format!("Skipped {skipped_question} for run {skipped_run}.")
    );
    let shown = run(&bot.home, &bot.credential, &["run", "show", &skipped_run]);
    assert!(
        !shown.starts_with(&format!("Run {skipped_run}: waiting")),
        "the skip resumes the run:\n{shown}"
    );
    let shown = run(
        &bot.home,
        &bot.credential,
        &["question", "show", &skipped_question],
    );
    assert!(
        shown.starts_with(&format!("Question {skipped_question}: skipped")),
        "{shown}"
    );
    assert!(
        run(&bot.home, &bot.credential, &["question", "list"])
            .trim()
            .is_empty()
    );
    let read = run(&bot.home, &bot.credential, &["chat", "read", &bot.chat]);
    assert!(!read.contains("User: skipped"), "{read}");
}

#[tokio::test(flavor = "multi_thread")]
async fn a_stopped_run_leaves_no_waiting_question_row() {
    let (bot, script) = question_bot().await;
    script.call("ask_user", serde_json::json!({"text": "Continue?"}));
    let sent = run(
        &bot.home,
        &bot.credential,
        &["chat", "send", "--chat", &bot.chat, "continue"],
    );
    let (run_id, question) = waiting_question(&sent);
    run(&bot.home, &bot.credential, &["run", "stop", &run_id]);
    assert!(
        run(&bot.home, &bot.credential, &["question", "list"])
            .trim()
            .is_empty()
    );
    assert!(
        run(&bot.home, &bot.credential, &["question", "show", &question])
            .starts_with(&format!("Question {question}: closed"))
    );
}

/// Creates one Standing Work through the Bot's real tool surface.
fn create_standing_work(
    bot: &QuestionBot,
    script: &Script,
    name: &str,
    when: serde_json::Value,
    prompt: &str,
) -> String {
    script.call(
        "standing_work_create",
        serde_json::json!({"name": name, "when": when, "prompt": prompt}),
    );
    script.say("created");
    let sent = run(
        &bot.home,
        &bot.credential,
        &["chat", "send", "--chat", &bot.chat, "create standing work"],
    );
    assert!(sent.contains("created"), "{sent}");
    let listed = run(
        &bot.home,
        &bot.credential,
        &["standing-work", "list", "--bot", &bot.bot],
    );
    listed
        .lines()
        .find(|line| line.contains(&format!("  {name}  ")))
        .map(first_word)
        .unwrap_or_else(|| panic!("the new Standing Work is not listed:\n{listed}"))
}

/// Returns the one list row for a Standing Work.
fn standing_work_line<'a>(listing: &'a str, work: &str) -> &'a str {
    listing
        .lines()
        .find(|line| line.split_whitespace().next() == Some(work))
        .unwrap_or_else(|| panic!("Standing Work {work} is not listed:\n{listing}"))
}

/// Returns the `next run` field from one Standing Work list row.
fn standing_next_run(listing: &str, work: &str) -> String {
    standing_work_line(listing, work)
        .split_once("next run ")
        .unwrap()
        .1
        .split("  ")
        .next()
        .unwrap()
        .to_owned()
}

/// Returns the original due time printed on one Firing line.
fn standing_firing_due(shown: &str, outcome: &str) -> Timestamp {
    let line = shown
        .lines()
        .find(|line| line.contains(&format!("  {outcome}  ")))
        .unwrap_or_else(|| panic!("no {outcome} Firing:\n{shown}"));
    line.split_once("scheduled ")
        .unwrap()
        .1
        .split_once(" [")
        .unwrap()
        .1
        .split_once(']')
        .unwrap()
        .0
        .parse()
        .unwrap()
}

/// Waits for a Standing Work detail view without sleeping.
async fn wait_for_standing_show(
    bot: &QuestionBot,
    work: &str,
    ready: impl Fn(&str) -> bool,
) -> String {
    let mut last = String::new();
    let waiting = async {
        loop {
            last = run(&bot.home, &bot.credential, &["standing-work", "show", work]);
            if ready(&last) {
                return last.clone();
            }
            tokio::task::yield_now().await;
        }
    };
    tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .unwrap_or_else(|_| panic!("the Standing Work view did not change:\n{last}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn standing_work_list_pause_resume_and_delete_follow_the_bot() {
    let (bot, script) = question_bot().await;
    let work = create_standing_work(
        &bot,
        &script,
        "daily report",
        serde_json::json!({"kind": "schedule", "every_seconds": 300}),
        "Report the standing work result.",
    );

    let listed = run(&bot.home, &bot.credential, &["standing-work", "list"]);
    let row = standing_work_line(&listed, &work);
    assert!(row.contains("Scout ("), "{row}");
    assert!(row.contains("daily report"), "{row}");
    assert!(row.contains("Every 5 minutes"), "{row}");
    assert!(row.contains("active, failures 0"), "{row}");
    assert!(standing_next_run(&listed, &work).ends_with("(UTC)"));
    assert_eq!(
        run(
            &bot.home,
            &bot.credential,
            &["standing-work", "list", "--bot", &bot.bot],
        ),
        listed
    );
    let shown = run(
        &bot.home,
        &bot.credential,
        &["standing-work", "show", &work],
    );
    assert!(
        shown.contains("  prompt Report the standing work result."),
        "{shown}"
    );
    assert!(shown.contains("  recent Firings:\n    none"), "{shown}");

    let paused = run(
        &bot.home,
        &bot.credential,
        &["standing-work", "pause", &work],
    );
    assert!(
        paused.starts_with(&format!("Paused Standing Work {work}")),
        "{paused}"
    );
    let paused_list = run(&bot.home, &bot.credential, &["standing-work", "list"]);
    assert!(standing_work_line(&paused_list, &work).contains("paused, failures 0"));
    assert_eq!(standing_next_run(&paused_list, &work), "none");

    let resumed = run(
        &bot.home,
        &bot.credential,
        &["standing-work", "resume", &work],
    );
    assert!(
        resumed.starts_with(&format!("Resumed Standing Work {work}")),
        "{resumed}"
    );
    let resumed_list = run(&bot.home, &bot.credential, &["standing-work", "list"]);
    assert!(standing_work_line(&resumed_list, &work).contains("active, failures 0"));
    assert_ne!(standing_next_run(&resumed_list, &work), "none");

    // A started Firing keeps the Run's later failure and explanation.
    script.fail();
    run(&bot.home, &bot.credential, &["standing-work", "run", &work]);
    let failed = wait_for_standing_show(&bot, &work, |shown| {
        shown
            .lines()
            .any(|line| line.contains("  started  ") && line.contains("  status failed"))
    })
    .await;
    assert!(
        failed
            .lines()
            .any(|line| line.trim_start().starts_with("error ")),
        "{failed}"
    );

    let deleted = run(
        &bot.home,
        &bot.credential,
        &["standing-work", "delete", &work],
    );
    assert_eq!(deleted.trim(), format!("Deleted Standing Work {work}."));
    assert!(
        !run(&bot.home, &bot.credential, &["standing-work", "list"]).contains(&work),
        "the deleted Standing Work is gone"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn standing_work_show_reports_firing_outcomes_and_watcher_checks() {
    let (bot, script) = question_bot().await;
    let workspace = bot
        .home
        .join("workspaces")
        .join(&bot.computer)
        .join(&bot.bot);
    std::fs::create_dir_all(&workspace).unwrap();
    let value = workspace.join("value.txt");
    std::fs::write(&value, "baseline").unwrap();
    let work = create_standing_work(
        &bot,
        &script,
        "watch value",
        serde_json::json!({
            "kind": "watch", "command": "cat value.txt", "every_seconds": 300
        }),
        "Explain the changed value.",
    );
    let requests = script.requests();

    let before = Timestamp::now();
    let ran = run(&bot.home, &bot.credential, &["standing-work", "run", &work]);
    let after = Timestamp::now();
    assert!(ran.contains("original due time = request time"), "{ran}");
    assert!(ran.contains("checking run "), "{ran}");
    let checked = wait_for_standing_show(&bot, &work, |shown| {
        shown.lines().any(|line| line.contains("  checked  "))
    })
    .await;
    let due = standing_firing_due(&checked, "checked");
    assert!(
        due >= before && due <= after,
        "due {due} not between {before} and {after}"
    );
    assert_eq!(script.requests(), requests, "a quiet check uses no Model");

    std::fs::write(&value, "changed").unwrap();
    script.say("the value changed");
    run(&bot.home, &bot.credential, &["standing-work", "run", &work]);
    let started = wait_for_standing_show(&bot, &work, |shown| {
        shown
            .lines()
            .any(|line| line.contains("  started  ") && line.contains("  status succeeded"))
            && shown.contains("a check found a change")
    })
    .await;
    assert_eq!(script.requests(), requests + 1);
    assert!(started.contains("  check "), "{started}");

    run(
        &bot.home,
        &bot.credential,
        &["standing-work", "pause", &work],
    );
    let skipped = run(&bot.home, &bot.credential, &["standing-work", "run", &work]);
    assert!(
        skipped.contains("skipped: the Standing Work is paused"),
        "{skipped}"
    );
    let shown = run(
        &bot.home,
        &bot.credential,
        &["standing-work", "show", &work],
    );
    assert_eq!(shown.matches("  checked  ").count(), 1, "{shown}");
    assert_eq!(shown.matches("  started  ").count(), 1, "{shown}");
    assert_eq!(shown.matches("  skipped  ").count(), 1, "{shown}");
    assert!(shown.contains("a check found a change"), "{shown}");
    assert!(shown.contains("the Standing Work is paused"), "{shown}");
}

#[tokio::test(flavor = "multi_thread")]
async fn standing_work_mutations_require_the_creator_or_bot_owner() {
    let (bot, script) = question_bot().await;
    let work = create_standing_work(
        &bot,
        &script,
        "owned",
        serde_json::json!({"kind": "schedule", "every_seconds": 300}),
        "do it",
    );
    let member = bot._directory.path().join("member").join("credential.json");
    let invitation = run(&bot.home, &bot.credential, &["invitation", "create"]);
    run(
        &bot.home,
        &member,
        &["join", &field(&invitation, "Invitation: "), "--name", "Eve"],
    );
    run(
        &bot.home,
        &bot.credential,
        &["bot", "share", &bot.bot, "--user", "Eve"],
    );
    assert!(
        run(
            &bot.home,
            &member,
            &["standing-work", "list", "--bot", &bot.bot]
        )
        .trim()
        .is_empty()
    );

    for command in ["pause", "delete"] {
        let refused = cli(&bot.home, &member, &["standing-work", command, &work]);
        assert!(!refused.status.success(), "a non-creator may not {command}");
        let stderr = String::from_utf8_lossy(&refused.stderr);
        assert!(
            stderr.contains("only the Standing Work creator or the Bot owner"),
            "stderr: {stderr}"
        );
    }
    assert!(
        standing_work_line(
            &run(&bot.home, &bot.credential, &["standing-work", "list"]),
            &work,
        )
        .contains("active, failures 0")
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_first_local_action_waits_for_approval() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    // The action appends, so running it twice would show up in the file; its
    // tab also proves a summary is escaped for the terminal.
    script.call(
        "shell",
        serde_json::json!({"command": "printf 'x\ty' >> proof.txt"}),
    );
    script.say("The proof was approved.");
    let directory = tempfile::tempdir().unwrap();
    let computer = bare_local_computer(directory, &base);
    let folder = computer.workspace.join(&computer.bot);

    // A non-TTY send reports the waiting run and exits successfully.
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "write the proof"],
    );
    let (run_id, approval) = waiting_run(&sent);
    assert!(
        sent.contains(&format!("answer with `neha approval allow {approval}`")),
        "{sent}"
    );

    // The run waits, and the approval covers an action that has not started.
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.starts_with(&format!("Run {run_id}: waiting")),
        "{shown}"
    );
    assert!(shown.contains(&format!("  approval {approval}")), "{shown}");
    assert!(
        !shown.contains("action "),
        "an unanswered approval covers an action that has not started:\n{shown}"
    );

    // The list and the show name the pending approval for this Bot.
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    let row = format!(
        "{approval}  {run_id}  {}  shell  first_use_local  shell: printf 'x\\\\ty' >> proof.txt",
        computer.bot
    );
    assert!(listed.lines().any(|line| line == row), "{listed}");
    let shown = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(shown.contains("  step "), "{shown}");
    assert!(shown.contains("  index 0"), "{shown}");
    assert!(shown.contains("  action "), "{shown}");
    let arguments = "{\"command\":\"printf 'x\\\\ty' >> proof.txt\"}";
    assert!(
        shown.contains(&format!("  arguments {arguments}")),
        "the show names the full action:\n{shown}"
    );
    assert!(
        !shown.contains("  rule "),
        "a first use is not the result of a rule:\n{shown}"
    );

    // A lasting answer cannot cover the first use of a Local Computer.
    let lasting = cli(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval, "--always"],
    );
    assert!(!lasting.status.success());
    let stderr = String::from_utf8_lossy(&lasting.stderr);
    assert!(
        stderr.contains("a lasting rule cannot cover the first use of a Local Computer"),
        "stderr: {stderr}"
    );

    let allowed = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    assert_eq!(
        allowed.trim(),
        format!("Allowed {approval} for run {run_id}.")
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert!(shown.contains("  reply "), "{shown}");
    // The action started after the answer and ran exactly once.
    assert_eq!(shown.matches("shell (succeeded)").count(), 1, "{shown}");
    assert_eq!(
        std::fs::read_to_string(folder.join("proof.txt")).unwrap(),
        "x\ty",
        "an allowed action runs exactly once"
    );
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(
        listed.trim().is_empty(),
        "the answered approval is no longer pending:\n{listed}"
    );
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    assert!(read.contains("Bot: The proof was approved."), "{read}");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_second_action_does_not_ask_after_an_allow() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "shell",
        serde_json::json!({"command": "printf x >> remembered.txt"}),
    );
    script.say("The first action ran.");
    script.call(
        "shell",
        serde_json::json!({"command": "printf x >> remembered.txt"}),
    );
    script.say("The second action ran.");
    let directory = tempfile::tempdir().unwrap();
    let computer = bare_local_computer(directory, &base);
    let folder = computer.workspace.join(&computer.bot);

    // The first use asks; the allow is remembered for this Bot and User.
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "first"],
    );
    let (run_id, approval) = waiting_run(&sent);
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert_eq!(
        std::fs::read_to_string(folder.join("remembered.txt")).unwrap(),
        "x"
    );

    // The same action does not ask again.
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--queue",
            "--chat",
            &computer.chat,
            "second",
        ],
    );
    assert!(
        !sent.contains("is waiting for approval"),
        "the remembered first use must not ask again:\n{sent}"
    );
    assert!(sent.contains("The second action ran."), "{sent}");
    assert_eq!(
        std::fs::read_to_string(folder.join("remembered.txt")).unwrap(),
        "xx",
        "both actions ran"
    );
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(listed.trim().is_empty(), "{listed}");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_always_allow_rule_answers_the_next_action() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);

    // An Ask rule makes the next matching action wait.
    let added = run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "ask",
            "--tool",
            "shell",
            "--command-prefix",
            "printf",
        ],
    );
    assert!(
        added.contains(": ask shell (command-prefix \"printf\")"),
        "{added}"
    );
    // A rule makes metacharacters ask, so the command stays a plain form.
    script.call("shell", serde_json::json!({"command": "printf always"}));
    script.say("The always-allowed action ran.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "always allow"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(listed.contains("  rule  shell: printf always"), "{listed}");
    let shown = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(shown.contains("  rule "), "{shown}");
    assert!(shown.contains("  index 0"), "{shown}");
    assert!(
        shown.contains("  arguments {\"command\":\"printf always\"}"),
        "{shown}"
    );

    // Always allow answers this approval and derives a lasting allow rule.
    let allowed = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval, "--always"],
    );
    assert_eq!(
        allowed.trim(),
        format!("Allowed {approval} for run {run_id}.")
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert!(shown.contains("shell (succeeded)"), "{shown}");
    let rules = run(&computer.home, &computer.credential, &["rule", "list"]);
    let rows: Vec<&str> = rules.lines().collect();
    assert_eq!(
        rows.len(),
        1,
        "the derived allow rule replaces the ask rule it covers:\n{rules}"
    );
    assert!(
        rows[0].ends_with("  allow  shell  command-prefix printf"),
        "{rules}"
    );
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(listed.trim().is_empty(), "{listed}");

    // A following identical action does not ask.
    script.call("shell", serde_json::json!({"command": "printf always"}));
    script.say("The next action ran without asking.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "again"],
    );
    assert!(
        !sent.contains("is waiting for approval"),
        "the derived allow rule answers the next matching action:\n{sent}"
    );
    assert!(
        sent.contains("The next action ran without asking."),
        "{sent}"
    );
    let run_id = first_word(&field(&sent, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(shown.contains("shell (succeeded)"), "{shown}");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_denied_action_ends_the_run() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    // A denied run never asks the Model again, so only its tool call is queued.
    script.call(
        "shell",
        serde_json::json!({"command": "printf x >> denied.txt"}),
    );
    let directory = tempfile::tempdir().unwrap();
    let computer = bare_local_computer(directory, &base);
    let folder = computer.workspace.join(&computer.bot);

    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "do not do it"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let denied = run(
        &computer.home,
        &computer.credential,
        &["approval", "deny", &approval],
    );
    assert_eq!(
        denied.trim(),
        format!("Denied {approval} for run {run_id}.")
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "failed");
    assert!(
        shown.contains("  error You denied the action, so I stopped."),
        "{shown}"
    );
    assert!(
        !shown.contains("shell (succeeded)"),
        "a denied action never runs:\n{shown}"
    );
    assert!(
        !folder.join("denied.txt").exists(),
        "a denied action writes nothing"
    );
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    assert!(
        read.contains("Bot: You denied the action, so I stopped."),
        "{read}"
    );
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(listed.trim().is_empty(), "{listed}");

    // A deny does not spend the first use: the same action asks again, and
    // allowing it then runs it once.
    script.call(
        "shell",
        serde_json::json!({"command": "printf x >> denied.txt"}),
    );
    script.say("It ran after a second answer.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "try again"],
    );
    assert!(
        sent.contains("is waiting for approval"),
        "a deny leaves the first use unapproved:\n{sent}"
    );
    let (second_run, second_approval) = waiting_run(&sent);
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &second_approval],
    );
    wait_for_run_status(
        &computer.home,
        &computer.credential,
        &second_run,
        "succeeded",
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("denied.txt")).unwrap(),
        "x",
        "the retried action runs exactly once"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_ask_rule_matches_only_its_command_prefix() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);

    run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "ask",
            "--tool",
            "shell",
            "--command-prefix",
            "printf",
        ],
    );
    script.call("shell", serde_json::json!({"command": "printf matched"}));
    script.say("The matching command ran.");

    // A command with the prefix asks.
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "matching"],
    );
    let (run_id, approval) = waiting_run(&sent);
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");

    // A command without the prefix does not ask.
    script.call("shell", serde_json::json!({"command": "echo unmatched"}));
    script.say("The other command ran.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "other"],
    );
    assert!(
        !sent.contains("is waiting for approval"),
        "only commands with the prefix should ask:\n{sent}"
    );
    assert!(sent.contains("The other command ran."), "{sent}");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_run_keeps_working_after_the_next_message_queues() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);
    run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "ask",
            "--tool",
            "shell",
            "--command-prefix",
            "printf",
        ],
    );
    // The first Run asks before its action; the second Message queues behind it.
    script.call("shell", serde_json::json!({"command": "printf one"}));
    script.say("The second one finished.");
    script.say("The first one finished.");
    let first = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "first"],
    );
    let (first_run, approval) = waiting_run(&first);

    // A Message sent while the Run waits leaves its approval pending.
    let (second, second_lines, _stderr) = spawn_cli(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--queue",
            "--chat",
            &computer.chat,
            "second",
        ],
    );
    let mut second_output = String::new();
    read_until(&second_lines, &mut second_output, "queued (position 1)");
    let waiting = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &first_run],
    );
    assert!(
        waiting.starts_with(&format!("Run {first_run}: waiting")),
        "the first run must keep waiting:\n{waiting}"
    );
    let allowed = cli(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    assert!(
        allowed.status.success(),
        "{}",
        String::from_utf8_lossy(&allowed.stderr)
    );
    let (second_ok, second_output) = finish(second, second_lines, second_output);
    assert!(second_ok, "the second send failed:\n{second_output}");
    let second_run = first_word(&field(&second_output, "run "));
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &second_run],
    );
    assert!(
        shown.starts_with(&format!("Run {second_run}: succeeded")),
        "{shown}"
    );

    // The first Run resumes and answers after its action.
    wait_until("the first run to finish", || {
        run(
            &computer.home,
            &computer.credential,
            &["run", "show", &first_run],
        )
        .contains(": succeeded")
    });
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    assert!(read.contains("Bot: The second one finished."), "{read}");
    assert!(read.contains("Bot: The first one finished."), "{read}");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_approval_survives_a_space_restart() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let mut computer = local_computer(directory, &base, &script);
    let folder = computer.workspace.join(&computer.bot);
    let added = run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "ask",
            "--tool",
            "shell",
            "--command-prefix",
            "touch",
        ],
    );
    let ask = first_word(&field(&added, "Added rule "));
    // A plain command: with a shell rule, a redirection would be ambiguous and
    // would ask without naming that rule.
    script.call(
        "shell",
        serde_json::json!({"command": "touch restarted.txt"}),
    );
    script.say("The action ran after the restart.");

    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "wait through a restart",
        ],
    );
    let (run_id, approval) = waiting_run(&sent);

    // The Space restarts while the approval waits.
    computer.restart_space();
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.starts_with(&format!("Run {run_id}: waiting")),
        "a restart keeps the waiting run waiting:\n{shown}"
    );
    assert!(shown.contains(&format!("  approval {approval}")), "{shown}");
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(
        listed.contains(&format!(
            "{approval}  {run_id}  {}  shell  rule  ",
            computer.bot
        )),
        "{listed}"
    );
    let shown = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(
        shown.contains(&format!("  rule {ask}")),
        "the pending approval still names its rule:\n{shown}"
    );
    assert!(shown.contains("  index 0"), "{shown}");
    assert!(
        shown.contains("  arguments {\"command\":\"touch restarted.txt\"}"),
        "{shown}"
    );

    // The answer after the restart resumes the run, and it runs once.
    let allowed = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    assert_eq!(
        allowed.trim(),
        format!("Allowed {approval} for run {run_id}.")
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert_eq!(
        shown.matches("shell (succeeded)").count(),
        1,
        "a resumed action runs exactly once:\n{shown}"
    );
    assert_eq!(
        std::fs::read_to_string(folder.join("restarted.txt")).unwrap(),
        "",
        "the resumed action's side effect is there exactly once"
    );
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    assert!(
        read.contains("Bot: The action ran after the restart."),
        "{read}"
    );

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_explicit_allow_rule_wins_over_a_wider_ask_rule() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);

    // A wide Ask rule covers every shell command; a narrower Allow rule wins
    // on the commands it names.
    let added = run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "ask",
            "--tool",
            "shell",
        ],
    );
    assert!(added.trim_end().ends_with(": ask shell"), "{added}");
    run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "allow",
            "--tool",
            "shell",
            "--command-prefix",
            "printf",
        ],
    );

    // The more specific Allow rule answers without asking.
    script.call("shell", serde_json::json!({"command": "printf fine"}));
    script.say("The allowed command ran.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "allowed"],
    );
    assert!(
        !sent.contains("is waiting for approval"),
        "a narrower allow rule wins over a wider ask rule:\n{sent}"
    );
    assert!(sent.contains("The allowed command ran."), "{sent}");

    // A command only the wide Ask rule matches still asks.
    script.call("shell", serde_json::json!({"command": "echo asked"}));
    script.say("The asked command ran.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "asked"],
    );
    let (run_id, approval) = waiting_run(&sent);
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_compound_command_asks_only_when_a_shell_rule_exists() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);

    // With no shell rule, a compound command runs under the default allow.
    script.call(
        "shell",
        serde_json::json!({"command": "printf one; printf two"}),
    );
    script.say("The compound command ran.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "compound"],
    );
    assert!(
        !sent.contains("is waiting for approval"),
        "with no shell rule the default allows the command:\n{sent}"
    );
    assert!(sent.contains("The compound command ran."), "{sent}");

    // A shell rule makes the prefix match after leading whitespace...
    let added = run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "ask",
            "--tool",
            "shell",
            "--command-prefix",
            "printf",
        ],
    );
    let ask = first_word(&field(&added, "Added rule "));
    script.call("shell", serde_json::json!({"command": "  printf padded"}));
    script.say("The padded command ran.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "padded"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let shown = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(shown.contains("  rule "), "{shown}");
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");

    // ...and a compound command is ambiguous for a prefix rule, so it asks
    // instead of slipping past the rule under another first word.
    script.call(
        "shell",
        serde_json::json!({"command": "echo safe; printf danger"}),
    );
    script.say("The compound command ran after the answer.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "compound again"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.starts_with(&format!("Run {run_id}: waiting")),
        "{shown}"
    );
    // An ambiguous form is guarded by no single rule, so the approval names
    // none: the User answers the action themselves.
    let shown = run(
        &computer.home,
        &computer.credential,
        &["approval", "show", &approval],
    );
    assert!(
        !shown.contains(&format!("  rule {ask}")),
        "an ambiguous action names no rule:\n{shown}"
    );
    run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert!(shown.contains("shell (succeeded)"), "{shown}");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_tty_card_names_the_scope_and_answers() {
    if !local_computer_ready() {
        return;
    }
    if !tty_available() {
        eprintln!("skipping the TTY card test: script(1) is not available");
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let computer = local_computer(directory, &base, &script);
    run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "ask",
            "--tool",
            "shell",
            "--command-prefix",
            "printf",
        ],
    );
    script.call("shell", serde_json::json!({"command": "printf card"}));
    script.say("The card answered.");
    let mut tty = TtyCli::spawn(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "on the card"],
    );

    // The card names the reason, what Always allow would cover, and whether
    // the action can be undone.
    let card = tty.expect_containing("for shell");
    assert!(card.contains("Approval "), "{card}");
    let reason = tty.expect_containing("reason:");
    assert!(reason.contains("a rule you set"), "{reason}");
    let scope = tty.expect_containing("Always allow covers:");
    assert!(
        scope.contains("shell commands starting with \"printf\""),
        "{scope}"
    );
    let undo = tty.expect_containing("cannot be undone");
    assert!(undo.contains("This action cannot be undone."), "{undo}");

    // Answering on the terminal is a real answer: Always allow derives the rule.
    tty.answer("A");
    let (ok, output) = tty.finish();
    assert!(ok, "the interactive send must finish:\n{output}");
    assert!(output.contains("The card answered."), "{output}");
    let rules = run(&computer.home, &computer.credential, &["rule", "list"]);
    assert!(
        rules.contains("  allow  shell  command-prefix printf"),
        "Always allow on the card creates the rule:\n{rules}"
    );
    let listed = run(&computer.home, &computer.credential, &["approval", "list"]);
    assert!(listed.trim().is_empty(), "{listed}");

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_decided_allow_resumes_after_a_restart_before_the_action() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let mut computer = local_computer(directory, &base, &script);
    run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "ask",
            "--tool",
            "shell",
            "--command-prefix",
            "printf",
        ],
    );
    script.call("shell", serde_json::json!({"command": "printf resumed"}));
    script.say("It resumed after the restart.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &["chat", "send", "--chat", &computer.chat, "wait for me"],
    );
    let (run_id, approval) = waiting_run(&sent);

    // The Computer leaves, so the allow can be decided while the pump cannot
    // start the action: the restart below then lands before the action.
    computer.daemon.kill();
    wait_for_computer_offline(&computer.home, &computer.credential, &computer.computer);
    let allowed = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    assert_eq!(
        allowed.trim(),
        format!("Allowed {approval} for run {run_id}.")
    );
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.starts_with(&format!("Run {run_id}: running")),
        "a decided allow leaves the run ready to resume:\n{shown}"
    );
    assert!(
        !shown.contains("action "),
        "the allow has not started the action yet:\n{shown}"
    );

    // The Space restarts before the action starts; the decided allow survives.
    computer.restart_space_only();
    let shown = run(
        &computer.home,
        &computer.credential,
        &["run", "show", &run_id],
    );
    assert!(
        shown.starts_with(&format!("Run {run_id}: running")),
        "a decided allow survives a restart before the action:\n{shown}"
    );
    assert!(!shown.contains("error "), "{shown}");

    // Reconnecting the Computer resumes the run: the action starts, runs, and
    // answers exactly once.
    let mut daemon = ComputerDaemon::spawn(
        &computer.machine,
        &computer.credential,
        &["computer", "run"],
    );
    daemon.expect_line(&format!(
        "Computer {} is running for {}.",
        computer.computer, computer.url
    ));
    wait_for_computer_online(&computer.home, &computer.credential, &computer.computer);
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "succeeded");
    assert_eq!(
        shown.matches("shell (succeeded)").count(),
        1,
        "a resumed action runs exactly once:\n{shown}"
    );
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    assert_eq!(
        read.matches("It resumed after the restart.").count(),
        1,
        "the resumed step replies exactly once:\n{read}"
    );

    drop(daemon);
    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_continues_after_a_completed_step() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-recover-")
        .tempdir_in("/var/tmp")
        .expect("the recovery test needs a writable /var/tmp");
    let mut computer = local_computer(directory, &base, &script);
    let folder = computer.workspace.join(&computer.bot);

    // Step one appends once; the next Model call is held so the Space can stop
    // after the record holds the completed step.
    script.call(
        "shell",
        serde_json::json!({"command": "printf x >> count.txt"}),
    );
    script.hold("the held answer");
    script.say("The recovered answer.");
    let (sender, receiver) = std::sync::mpsc::channel();
    let home = computer.home.clone();
    let credential = computer.credential.clone();
    let chat = computer.chat.clone();
    std::thread::spawn(move || {
        let output = cli(
            &home,
            &credential,
            &["chat", "send", "--chat", &chat, "recover this"],
        );
        let _ = sender.send(output);
    });
    // The fixture's first use used the first two replies; request four is the
    // step after our action, so the action's result and step are in the record.
    wait_until("the first step to be recorded", || script.requests() >= 4);

    computer.restart_space();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let read = run(
            &computer.home,
            &computer.credential,
            &["chat", "read", &computer.chat],
        );
        if read.contains("The recovered answer.") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the recovered answer:\n{read}\n\
             count: {:?}",
            std::fs::read_to_string(folder.join("count.txt"))
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        std::fs::read_to_string(folder.join("count.txt")).unwrap(),
        "x",
        "the completed action is replayed, not run again"
    );
    let _ = receiver.recv_timeout(Duration::from_secs(10));

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_restart_replays_a_refused_call_and_runs_the_one_after_it() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::Builder::new()
        .prefix("neha-e2e-refused-")
        .tempdir_in("/var/tmp")
        .expect("the recovery test needs a writable /var/tmp");
    let mut computer = local_computer(directory, &base, &script);
    let folder = computer.workspace.join(&computer.bot);

    // One step has a refused call first, then a valid action. The refusal is
    // recorded as a failed result; a replay must keep it and run the valid
    // action once, not fail the run.
    script.calls(&[
        ("unknown_tool", serde_json::json!({})),
        (
            "shell",
            serde_json::json!({"command": "printf x >> count.txt"}),
        ),
    ]);
    script.hold("the held answer");
    script.say("The recovered answer.");
    let (sender, receiver) = std::sync::mpsc::channel();
    let home = computer.home.clone();
    let credential = computer.credential.clone();
    let chat = computer.chat.clone();
    std::thread::spawn(move || {
        let output = cli(
            &home,
            &credential,
            &["chat", "send", "--chat", &chat, "recover a refusal"],
        );
        let _ = sender.send(output);
    });
    wait_until("the first step to be recorded", || script.requests() >= 4);

    computer.restart_space();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let read = run(
            &computer.home,
            &computer.credential,
            &["chat", "read", &computer.chat],
        );
        if read.contains("The recovered answer.") {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "timed out waiting for the recovered answer:\n{read}"
        );
        std::thread::sleep(Duration::from_millis(50));
    }
    assert_eq!(
        std::fs::read_to_string(folder.join("count.txt")).unwrap(),
        "x",
        "the action after a refused call runs exactly once"
    );
    let _ = receiver.recv_timeout(Duration::from_secs(10));

    drop(computer);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_allow_at_an_action_already_started_fails_after_a_restart() {
    if !local_computer_ready() {
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    let directory = tempfile::tempdir().unwrap();
    let mut computer = local_computer(directory, &base, &script);
    run(
        &computer.home,
        &computer.credential,
        &[
            "rule",
            "add",
            "--bot",
            &computer.bot,
            "--effect",
            "ask",
            "--tool",
            "shell",
            "--command-prefix",
            "sleep",
        ],
    );
    // The action is still running when the Space goes away.
    script.call("shell", serde_json::json!({"command": "sleep 3"}));
    script.say("The action finished.");
    let sent = run(
        &computer.home,
        &computer.credential,
        &[
            "chat",
            "send",
            "--chat",
            &computer.chat,
            "restart mid-action",
        ],
    );
    let (run_id, approval) = waiting_run(&sent);
    let allowed = run(
        &computer.home,
        &computer.credential,
        &["approval", "allow", &approval],
    );
    assert_eq!(
        allowed.trim(),
        format!("Allowed {approval} for run {run_id}.")
    );

    // The approved action starts and stays in flight; a restart now cannot
    // resume it without running the action twice.
    wait_until("the approved action to start", || {
        run(
            &computer.home,
            &computer.credential,
            &["run", "show", &run_id],
        )
        .contains("shell (unknown)")
    });
    computer.restart_space();
    let shown = wait_for_run_status(&computer.home, &computer.credential, &run_id, "failed");
    assert!(
        shown.contains("cannot be verified"),
        "a restart after an unverifiable action started must not resume it:\n{shown}"
    );
    assert!(
        !shown.contains("shell (succeeded)"),
        "the action must not be reported as finished:\n{shown}"
    );
    let read = run(
        &computer.home,
        &computer.credential,
        &["chat", "read", &computer.chat],
    );
    assert!(
        read.contains("Bot: I could not continue after the interruption:"),
        "{read}"
    );
    assert!(
        !read.contains("The action finished."),
        "the Model's next reply must never be used:\n{read}"
    );

    drop(computer);
    provider_task.abort();
}

#[test]
fn a_bot_owner_renames_it_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let (server, url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));
    assert!(run(&home, &credential, &["bot", "list"]).contains("Scout"));

    // The Space trims the name the owner sends, so the name it shows is the
    // name it recorded.
    let renamed = run(
        &home,
        &credential,
        &["bot", "rename", &bot, "  Pathfinder  "],
    );
    assert!(renamed.contains("Renamed Bot"), "{renamed}");
    assert!(renamed.contains("Pathfinder"), "{renamed}");
    let listed = run(&home, &credential, &["bot", "list"]);
    assert!(listed.contains("Pathfinder"), "{listed}");
    assert!(!listed.contains("Scout"), "{listed}");

    // A blank name is refused and the old name stays.
    let blank = cli(&home, &credential, &["bot", "rename", &bot, "   "]);
    assert!(!blank.status.success());
    let stderr = String::from_utf8_lossy(&blank.stderr);
    assert!(stderr.contains("needs a name"), "{stderr}");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("Pathfinder"), "{shown}");

    // The rename replays from the record after a restart.
    let port = space_port(&url);
    drop(server);
    let (_server, restarted_url, _invite) = serve_on(&home, port);
    assert_eq!(restarted_url, url, "the Space restarts on its own address");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("Pathfinder"), "{shown}");
}

#[test]
fn a_bot_owner_chooses_the_primary_bot_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let (server, url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");

    // A Space that never offered a Bot has an empty slot.
    assert_eq!(
        run(&home, &credential, &["bot", "primary"]).trim(),
        "No Primary Bot."
    );

    let scout = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Scout"]),
        "Created Bot ",
    ));
    let writer = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Writer"]),
        "Created Bot ",
    ));

    let set = run(&home, &credential, &["bot", "primary", "set", &scout]);
    assert!(set.contains(&scout), "{set}");
    let viewed = run(&home, &credential, &["bot", "primary"]);
    assert!(
        viewed.contains(&scout) && viewed.contains("Scout"),
        "{viewed}"
    );
    let listed = run(&home, &credential, &["bot", "list"]);
    let line = listed
        .lines()
        .find(|line| line.contains("Scout"))
        .expect("Scout is listed");
    assert!(line.ends_with("primary"), "{line}");
    let writer_line = listed
        .lines()
        .find(|line| line.contains("Writer"))
        .expect("Writer is listed");
    assert!(!writer_line.ends_with("primary"), "{writer_line}");

    // The slot replaces, and clearing it is the answer the record keeps.
    run(&home, &credential, &["bot", "primary", "set", &writer]);
    let viewed = run(&home, &credential, &["bot", "primary"]);
    assert!(viewed.contains(&writer), "{viewed}");
    run(&home, &credential, &["bot", "primary", "clear"]);
    assert_eq!(
        run(&home, &credential, &["bot", "primary"]).trim(),
        "No Primary Bot."
    );

    // The cleared slot replays from the record after a restart.
    let port = space_port(&url);
    drop(server);
    let (_server, _url, _invite) = serve_on(&home, port);
    assert_eq!(
        run(&home, &credential, &["bot", "primary"]).trim(),
        "No Primary Bot."
    );
}

#[test]
fn a_bot_owner_turns_space_management_on_and_off_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let (server, url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let bot = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Scout"]),
        "Created Bot ",
    ));

    let on = run(
        &home,
        &credential,
        &["bot", "set", &bot, "--manage-bots", "on"],
    );
    assert!(on.contains("manage Bots and Groups: on"), "{on}");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("manage Bots and Groups: on"), "{shown}");
    let listed = run(&home, &credential, &["bot", "list"]);
    let line = listed
        .lines()
        .find(|line| line.contains("Scout"))
        .expect("Scout is listed");
    assert!(line.ends_with("manage"), "{line}");

    // The capability is projected from the record after a restart.
    let port = space_port(&url);
    drop(server);
    let (_server, _url, _invite) = serve_on(&home, port);
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("manage Bots and Groups: on"), "{shown}");

    let off = run(
        &home,
        &credential,
        &["bot", "set", &bot, "--manage-bots", "off"],
    );
    assert!(off.contains("manage Bots and Groups: off"), "{off}");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("manage Bots and Groups: off"), "{shown}");
    let listed = run(&home, &credential, &["bot", "list"]);
    let line = listed
        .lines()
        .find(|line| line.contains("Scout"))
        .expect("Scout is listed");
    assert!(!line.ends_with("manage"), "{line}");
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_send_uses_the_primary_bot_when_a_space_has_several_chats() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (base, script, provider_task) = scripted_provider().await;

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    // The Provider write offered Neha; the test names its own two Bots.
    let scout = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Scout"]),
        "Created Bot ",
    ));
    let writer = first_word(&field(
        &run(&home, &credential, &["bot", "create", "Writer"]),
        "Created Bot ",
    ));
    run(&home, &credential, &["bot", "primary", "set", &writer]);
    let chats = run(&home, &credential, &["chat", "list"]);
    let chat_of = |bot: &str| {
        chats
            .lines()
            .find(|line| line.split_whitespace().nth(2) == Some(bot))
            .and_then(|line| line.split_whitespace().next())
            .map(str::to_owned)
            .expect("the Bot has a Chat")
    };
    let writer_chat = chat_of(&writer);
    let scout_chat = chat_of(&scout);

    // No --bot and no --chat: the Primary Bot is the target.
    script.say("Hello from the primary.");
    let sent = run(&home, &credential, &["chat", "send", "hello"]);
    assert!(sent.contains("Hello from the primary."), "{sent}");
    assert!(run(&home, &credential, &["chat", "read", &writer_chat]).contains("User: hello"));
    assert!(
        !run(&home, &credential, &["chat", "read", &scout_chat]).contains("hello"),
        "the other Chat stays untouched"
    );

    // Without a Primary Bot, several Chats stay ambiguous.
    run(&home, &credential, &["bot", "primary", "clear"]);
    let ambiguous = cli(&home, &credential, &["chat", "send", "again"]);
    assert!(!ambiguous.status.success());
    let stderr = String::from_utf8_lossy(&ambiguous.stderr);
    assert!(
        stderr.contains("pass --chat or --bot"),
        "several Chats need an identifier: {stderr}"
    );

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_bot_owner_reads_and_removes_memory_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let (base, script, provider_task) = scripted_provider().await;
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));
    let chat = field(&created, "Chat:");
    let user = field(&run(&home, &credential, &["whoami"]), "Id: ");

    // A Bot with no memory says how a User writes one, and how much room each
    // kind has.
    let empty = run(&home, &credential, &["bot", "memory", &bot]);
    assert!(
        empty.contains("No memory entries. Ask the Bot in a Chat to remember something."),
        "{empty}"
    );
    assert!(empty.contains("rule: 0 B used / 4.0 KiB limit"), "{empty}");
    assert!(empty.contains("note: 0 B used / 16 KiB limit"), "{empty}");

    // The list shape names no Bot, so the CLI refuses it instead of reading
    // some other Bot's memory.
    let missing = cli(&home, &credential, &["bot", "memory"]);
    assert!(!missing.status.success(), "`bot memory` needs a Bot");
    let stderr = String::from_utf8_lossy(&missing.stderr);
    assert!(stderr.contains("needs a Bot"), "{stderr}");

    // A run the owner starts writes a rule; the CLI shows its id, kind, scope,
    // author, source, size, and content, with the text escaped onto one line.
    let rule = "Keep the deploy notes current.\n\tCheck them every week.";
    script.call(
        "remember",
        serde_json::json!({"kind": "rule", "scope": "owner", "text": rule}),
    );
    script.say("I will remember.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "remember the deploy notes"],
    );
    assert!(sent.contains("I will remember."), "{sent}");

    let listed = run(&home, &credential, &["bot", "memory", &bot]);
    let row = listed.lines().next().expect("the memory entry line");
    let memory = first_word(row);
    assert!(row.contains("  rule  owner  "), "{listed}");
    assert!(row.contains(&format!("author {user}")), "{listed}");
    assert!(row.contains("source run "), "{listed}");
    assert!(
        listed.contains(r"Keep the deploy notes current.\n\tCheck them every week."),
        "the entry's line breaks are escaped:\n{listed}"
    );
    assert!(
        listed.contains(&format!("rule: {} B used / 4.0 KiB limit", rule.len())),
        "{listed}"
    );
    assert!(listed.contains("note: 0 B used / 16 KiB limit"), "{listed}");

    // The owner removes the entry by the id the listing printed.
    let removed = run(
        &home,
        &credential,
        &["bot", "memory", "remove", &bot, &memory],
    );
    assert!(
        removed.contains(&format!("Removed memory {memory}.")),
        "{removed}"
    );
    let empty_again = run(&home, &credential, &["bot", "memory", &bot]);
    assert!(
        empty_again.contains("Ask the Bot in a Chat to remember something."),
        "{empty_again}"
    );
    assert!(
        empty_again.contains("rule: 0 B used / 4.0 KiB limit"),
        "{empty_again}"
    );

    // A removal the Space refuses exits non-zero with its reason.
    let refused = cli(
        &home,
        &credential,
        &["bot", "memory", "remove", &bot, &memory],
    );
    assert!(!refused.status.success(), "a removed entry is gone");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("no such memory entry"), "{stderr}");

    provider_task.abort();
    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn chat_read_marks_a_compacted_chat_without_its_summary() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let (base, script, provider_task) = scripted_provider().await;
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let chat = field(&created, "Chat:");

    // Two Messages build the Chat's history; the third request is refused as
    // larger than the context, so the run compacts the span, writes its
    // summary, and retries.
    let summary = "an earlier summary standing in for the first notes";
    // Long Messages make a short summary strictly shorter than the span it
    // replaces, so the refused request is retried.
    let long = |prefix: &str| format!("{prefix}{}", "x".repeat(200));
    for (text, reply) in [
        (long("first "), "first done".to_owned()),
        (long("second "), "second done".to_owned()),
    ] {
        script.say(&reply);
        let sent = run(
            &home,
            &credential,
            &["chat", "send", "--chat", &chat, &text],
        );
        assert!(sent.contains(&reply), "{sent}");
    }
    script.too_large();
    script.say(r#"[{"text": "the owner sent two notes"}]"#);
    script.say(summary);
    script.say("done after the retry");
    let third = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "third"],
    );
    // `chat send` still echoes the run's reply after a compaction.
    assert!(third.contains("done after the retry"), "{third}");

    let read = run(&home, &credential, &["chat", "read", &chat]);
    let lines: Vec<&str> = read.lines().collect();
    let position = |line: &str| -> usize {
        lines
            .iter()
            .position(|shown| shown.contains(line))
            .unwrap_or_else(|| panic!("no `{line}` Message in:\n{read}"))
    };
    let first = position("User: first");
    let (second, third) = (position("User: second"), position("User: third"));
    let marker = lines
        .iter()
        .position(|line| line == &"  (earlier Messages were compacted)")
        .unwrap_or_else(|| panic!("no compaction marker in:\n{read}"));
    // The boundary is inside the first dialogue, so the marker follows one of
    // its Messages and the third Message stays after the summary's span.
    assert!(
        first < marker && marker < second && second < third,
        "the marker follows a compacted Message:\n{read}"
    );
    assert_eq!(
        read.matches("(earlier Messages were compacted)").count(),
        1,
        "one Message ends the compacted span:\n{read}"
    );
    assert!(
        !read.contains(summary),
        "the summary text is never printed:\n{read}"
    );
    // Every original Message stays in the listing, the compacted span included.
    for expected in [
        "User: first",
        "Bot: first done",
        "User: second",
        "Bot: second done",
        "User: third",
        "Bot: done after the retry",
    ] {
        assert!(read.contains(expected), "`{expected}` is missing:\n{read}");
    }

    provider_task.abort();
    drop(server);
}

#[test]
fn the_admin_changes_the_default_model_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let (server, url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:1/v1",
            "--model",
            "alpha",
            "--model",
            "beta",
        ],
    );
    let id_of = |listing: &str, name: &str| -> String {
        listing
            .lines()
            .find(|line| line.split_whitespace().nth(1) == Some(name))
            .and_then(|line| line.split_whitespace().next())
            .unwrap_or_else(|| panic!("no Model {name} in:\n{listing}"))
            .to_owned()
    };
    let default_lines = |listing: &str| -> Vec<String> {
        listing
            .lines()
            .filter(|line| line.contains("default"))
            .map(ToOwned::to_owned)
            .collect()
    };

    let listed = run(&home, &credential, &["model", "list"]);
    let alpha = id_of(&listed, "alpha");
    let beta = id_of(&listed, "beta");
    let defaults = default_lines(&listed);
    assert_eq!(defaults.len(), 1, "{listed}");
    assert!(defaults[0].starts_with(&alpha), "{listed}");

    // The Admin moves the Space's default to the other Model.
    let changed = run(&home, &credential, &["model", "default", &beta]);
    assert!(changed.contains(&beta), "{changed}");
    assert!(changed.contains("beta"), "{changed}");
    let listed = run(&home, &credential, &["model", "list"]);
    let defaults = default_lines(&listed);
    assert_eq!(defaults.len(), 1, "one Model stays default:\n{listed}");
    assert!(defaults[0].starts_with(&beta), "{listed}");
    assert!(
        listed
            .lines()
            .any(|line| line.starts_with(&alpha) && !line.contains("default")),
        "the other Model is still offered:\n{listed}"
    );

    // A Model this Space does not offer cannot become the default.
    let missing = neha::id::Id::new().to_string();
    let refused = cli(&home, &credential, &["model", "default", &missing]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("no such Model"), "{stderr}");

    // The default replays from the record after a restart.
    let port = space_port(&url);
    drop(server);
    let (_server, restarted_url, _invite) = serve_on(&home, port);
    assert_eq!(restarted_url, url, "the Space restarts on its own address");
    let listed = run(&home, &credential, &["model", "list"]);
    let defaults = default_lines(&listed);
    assert_eq!(defaults.len(), 1, "the replay holds one default:\n{listed}");
    assert!(defaults[0].starts_with(&beta), "{listed}");
}

#[test]
fn a_bot_owner_resets_its_model_and_thinking_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let (server, url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:1/v1",
            "--model",
            "alpha",
            "--thinks",
        ],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let model = listed
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some("alpha"))
        .map(first_word)
        .expect("the Model is listed");
    let created = run(
        &home,
        &credential,
        &[
            "bot",
            "create",
            "Scout",
            "--model",
            &model,
            "--thinking",
            "low",
        ],
    );
    let bot = first_word(&field(&created, "Created Bot "));
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains(&format!("model: {model}")), "{shown}");
    assert!(shown.contains("thinking: low"), "{shown}");

    // A reset and a choice at once is refused.
    let refused = cli(
        &home,
        &credential,
        &["bot", "set", &bot, "--model", &model, "--reset-model"],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("resets or chooses its Model"), "{stderr}");

    // Each reset restores one Space default and leaves the other choice.
    let reset = run(&home, &credential, &["bot", "set", &bot, "--reset-model"]);
    assert!(reset.contains("model: Space default"), "{reset}");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        !shown.contains("model:"),
        "the Model reset applies:\n{shown}"
    );
    assert!(shown.contains("thinking: low"), "{shown}");

    let reset = run(
        &home,
        &credential,
        &["bot", "set", &bot, "--reset-thinking"],
    );
    assert!(reset.contains("thinking: Space default"), "{reset}");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        !shown.contains("thinking:"),
        "the level reset applies:\n{shown}"
    );

    // Neither reset flag alone is a change the CLI accepts.
    let empty = cli(&home, &credential, &["bot", "set", &bot]);
    assert!(!empty.status.success());
    let stderr = String::from_utf8_lossy(&empty.stderr);
    assert!(stderr.contains("--reset-model"), "{stderr}");

    // The resets replay from the record after a restart.
    let port = space_port(&url);
    drop(server);
    let (_server, restarted_url, _invite) = serve_on(&home, port);
    assert_eq!(restarted_url, url, "the Space restarts on its own address");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        !shown.contains("model:"),
        "the Model reset replays:\n{shown}"
    );
    assert!(
        !shown.contains("thinking:"),
        "the level reset replays:\n{shown}"
    );
}

#[test]
fn a_provider_whose_default_cannot_think_leaves_the_bot_to_its_next_request() {
    let directory = tempfile::tempdir().unwrap();
    let (server, _url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:1/v1",
            "--model",
            "thinker",
            "--thinks",
        ],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let thinker = listed
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some("thinker"))
        .map(first_word)
        .expect("thinker is listed");
    let defaults = |listing: &str| -> Vec<String> {
        listing
            .lines()
            .filter(|line| line.contains("default"))
            .map(ToOwned::to_owned)
            .collect()
    };
    let before = defaults(&listed);
    assert_eq!(before.len(), 1, "{listed}");
    assert!(before[0].starts_with(&thinker), "{listed}");

    let created = run(
        &home,
        &credential,
        &["bot", "create", "Scout", "--thinking", "high"],
    );
    let bot = first_word(&field(&created, "Created Bot "));

    // The second Provider's only Model cannot think; it becomes the default
    // while the Bot keeps `high`.
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:2/v1",
            "--model",
            "plain",
        ],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let plain = listed
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some("plain"))
        .map(first_word)
        .expect("plain is listed");
    let after = defaults(&listed);
    assert_eq!(after.len(), 1, "{listed}");
    assert!(after[0].starts_with(&plain), "the default moved:\n{listed}");

    // The Bot keeps its level, and its next message is refused.
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(shown.contains("thinking: high"), "{shown}");
    let sent = cli(
        &home,
        &credential,
        &["chat", "send", "--bot", &bot, "hello"],
    );
    let said = format!(
        "{}{}",
        String::from_utf8_lossy(&sent.stdout),
        String::from_utf8_lossy(&sent.stderr)
    );
    assert!(said.contains("cannot think"), "{said}");

    // Giving up the level leaves the Bot runnable on the new default.
    run(
        &home,
        &credential,
        &["bot", "set", &bot, "--reset-thinking"],
    );
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(!shown.contains("thinking:"), "{shown}");

    drop(server);
}

#[test]
fn a_provider_refresh_that_retires_a_bots_model_leaves_the_choice() {
    let directory = tempfile::tempdir().unwrap();
    let (server, _url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (endpoint, _served) = models_endpoint(r#"[{"id":"survivor"}]"#);

    // A thinking Model the Bot picks explicitly; the endpoint will later
    // stop offering it.
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &endpoint,
            "--model",
            "thinker",
            "--thinks",
        ],
    );
    let listed = run(&home, &credential, &["model", "list"]);
    let thinker = listed
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some("thinker"))
        .map(first_word)
        .expect("thinker is listed");
    let created = run(
        &home,
        &credential,
        &[
            "bot",
            "create",
            "Scout",
            "--model",
            &thinker,
            "--thinking",
            "high",
        ],
    );
    let bot = first_word(&field(&created, "Created Bot "));

    // Another Provider's non-thinking Model becomes the Space default, so the
    // Bot no longer inherits it but would after its own Model retired.
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            "http://127.0.0.1:9/v1",
            "--model",
            "plain",
        ],
    );
    let defaults = |listing: &str| -> Vec<String> {
        listing
            .lines()
            .filter(|line| line.contains("default"))
            .map(ToOwned::to_owned)
            .collect()
    };
    let listed = run(&home, &credential, &["model", "list"]);
    let plain = listed
        .lines()
        .find(|line| line.split_whitespace().nth(1) == Some("plain"))
        .map(first_word)
        .expect("plain is listed");
    let before = defaults(&listed);
    assert_eq!(before.len(), 1, "{listed}");
    assert!(before[0].starts_with(&plain), "{listed}");

    // The refresh retires `thinker`: it succeeds and the Bot keeps its choice.
    let providers = run(&home, &credential, &["provider", "list"]);
    let provider = providers
        .lines()
        .find(|line| line.contains(&endpoint))
        .map(first_word)
        .expect("the first Provider is listed");
    run(&home, &credential, &["provider", "refresh", &provider]);
    let listed = run(&home, &credential, &["model", "list"]);
    assert!(listed.contains("survivor"), "{listed}");
    assert_eq!(defaults(&listed), before, "the default stays");
    let shown = run(&home, &credential, &["bot", "show", &bot]);
    assert!(
        shown.contains(&format!("model: {thinker}")),
        "the choice stays:\n{shown}"
    );
    assert!(shown.contains("thinking: high"), "{shown}");

    // The next request fails before a Model call and names the Model.
    let failed = cli(
        &home,
        &credential,
        &["chat", "send", "--bot", &bot, "hello"],
    );
    assert!(!failed.status.success());
    let stderr = String::from_utf8_lossy(&failed.stderr);
    assert!(
        stderr.contains("no longer available") && stderr.contains("thinker"),
        "{stderr}"
    );

    drop(server);
}

/// Writes a skill directory with one script and returns its path.
fn write_skill(directory: &Path, script: &str) -> PathBuf {
    let skill = directory.join("weekly-report");
    std::fs::create_dir_all(skill.join("scripts")).unwrap();
    std::fs::write(
        skill.join("SKILL.md"),
        "---\nname: weekly-report\ndescription: Write the weekly status report.\n---\nRun the script.",
    )
    .unwrap();
    std::fs::write(skill.join("scripts").join("collect.sh"), script).unwrap();

    skill
}

#[tokio::test(flavor = "multi_thread")]
async fn a_skill_runs_its_script_after_one_answer() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let (base, script, provider_task) = scripted_provider().await;
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );

    // The skill is added from a directory and listed in the Space's library.
    let skill_directory = write_skill(directory.path(), "printf 'collected %s' \"$1\"");
    let added = run(
        &home,
        &credential,
        &["skill", "add", skill_directory.to_str().unwrap()],
    );
    assert!(added.starts_with("Added skill "), "{added}");
    let skill = first_word(&field(&added, "Added skill "));
    let listed = run(&home, &credential, &["skill", "list"]);
    assert!(
        listed.contains("space  weekly-report  1 script(s)"),
        "the Space's library lists the skill:\n{listed}"
    );

    let created = run(
        &home,
        &credential,
        &["bot", "create", "Scout", "--computer", "hosted"],
    );
    let bot = first_word(&field(&created, "Created Bot "));
    let chat = field(&created, "Chat:");
    let enabled = run(
        &home,
        &credential,
        &["bot", "skill", "enable", &bot, &skill],
    );
    assert!(enabled.contains("may use skill"), "{enabled}");
    let for_bot = run(&home, &credential, &["skill", "list", "--bot", &bot]);
    assert!(for_bot.contains("weekly-report"), "{for_bot}");

    // The first run of the script asks, whatever Computer runs it.
    script.call(
        "run_skill_script",
        serde_json::json!({
            "skill": "weekly-report",
            "script": "collect.sh",
            "arguments": ["q4"],
        }),
    );
    script.say("The report is ready.");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "write the report"],
    );
    let (run_id, approval) = waiting_run(&sent);
    let listed = run(&home, &credential, &["approval", "list"]);
    let row = format!("{approval}  {run_id}  {bot}  run_skill_script  first_script_run  ");
    assert!(
        listed.lines().any(|line| line.starts_with(&row)),
        "the approval names the skill's script run:\n{listed}"
    );
    let shown = run(&home, &credential, &["approval", "show", &approval]);
    assert!(shown.contains("  arguments "), "{shown}");

    // Always allow covers that script alone, and the run finishes.
    let decided = run(
        &home,
        &credential,
        &["approval", "allow", &approval, "--always"],
    );
    assert!(decided.contains("Allowed"), "{decided}");
    let finished = wait_for_run_status(&home, &credential, &run_id, "succeeded");
    assert!(
        finished.contains("run_skill_script (succeeded)"),
        "{finished}"
    );
    let read = run(&home, &credential, &["chat", "read", &chat]);
    assert!(
        read.lines()
            .last()
            .unwrap_or_default()
            .ends_with("The report is ready."),
        "{read}"
    );

    // The lasting rule answers the second run.
    script.call(
        "run_skill_script",
        serde_json::json!({
            "skill": "weekly-report",
            "script": "collect.sh",
            "arguments": ["q5"],
        }),
    );
    script.say("The second report is ready.");
    let second = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "write it again"],
    );
    assert!(
        second.contains("The second report is ready."),
        "a lasting rule answers the second run:\n{second}"
    );

    // The rule names the skill and the script, and only that pair.
    let rules = run(&home, &credential, &["rule", "list", "--bot", &bot]);
    assert!(rules.contains("run_skill_script"), "{rules}");

    // The derived rule names the skill and the script it covers.
    let rules = run(&home, &credential, &["rule", "list", "--bot", &bot]);
    assert!(
        rules.contains("run_skill_script  skill weekly-report  script collect.sh"),
        "{rules}"
    );

    // An Ask rule for one skill's script names the pair it matches.
    let asked = run(
        &home,
        &credential,
        &[
            "rule",
            "add",
            "--bot",
            &bot,
            "--effect",
            "ask",
            "--tool",
            "run_skill_script",
            "--skill",
            "weekly-report",
            "--script",
            "collect.sh",
        ],
    );
    assert!(
        asked.contains("(skill \"weekly-report\", script \"collect.sh\")"),
        "{asked}"
    );
    let removed_rule = first_word(&field(&asked, "Added rule "));
    let listed = run(&home, &credential, &["rule", "list", "--bot", &bot]);
    assert!(
        listed.contains(&format!("{removed_rule}  {bot}  ask")),
        "{listed}"
    );
    run(&home, &credential, &["rule", "remove", &removed_rule]);

    // `rule add` asks for the pair: the tool alone names nothing to match.
    let refused = cli(
        &home,
        &credential,
        &[
            "rule",
            "add",
            "--bot",
            &bot,
            "--effect",
            "ask",
            "--tool",
            "run_skill_script",
        ],
    );
    assert!(!refused.status.success(), "`rule add` asks for the pair");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("needs --skill"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // Removing the skill takes it away from the Bot and from the listing.
    let removed = run(&home, &credential, &["skill", "remove", &skill]);
    assert!(
        removed.contains("Removed skill weekly-report."),
        "{removed}"
    );
    let for_bot = run(&home, &credential, &["skill", "list", "--bot", &bot]);
    assert!(
        for_bot.trim().is_empty(),
        "the Bot has no skills left:\n{for_bot}"
    );

    drop(server);
    provider_task.abort();
}

/// At `trace`, a dependency's own request and message logs must stay off: the
/// CLI sends its bearer token in the WebSocket handshake, and Tungstenite would
/// print the whole request. Only Neha's allowlisted targets are enabled.
#[test]
fn a_trace_level_never_logs_the_saved_bearer_token() {
    let directory = tempfile::tempdir().expect("directory");
    let (_server, _url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&credential).expect("the credential file"))
            .expect("the credential is JSON");
    let token = saved["token"].as_str().expect("a device token").to_owned();
    assert!(!token.is_empty());

    let output = Command::new(BIN)
        .args(["bot", "list"])
        .env("NEHA_HOME", &home)
        .env("NEHA_CREDENTIAL", &credential)
        .env("NEHA_PASSWORD", PASSWORD)
        .env("NEHA_LOG", "trace")
        .output()
        .expect("neha runs");
    assert!(
        output.status.success(),
        "`neha bot list` failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        !stderr.contains(&token),
        "the bearer token appeared in trace logs"
    );
    assert!(!stderr.is_empty(), "the trace run wrote no diagnostic");
    for line in stderr.lines() {
        let value: serde_json::Value = serde_json::from_str(line).unwrap_or_else(|error| {
            panic!("a dependency wrote a non-diagnostic line: {line}: {error}")
        });
        assert!(
            value["event"].is_string(),
            "a line without an event: {line}"
        );
    }
}

#[test]
fn a_cli_signs_in_with_a_device_code_from_another_terminal() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let admin = directory.path().join("admin").join("credential.json");
    let terminal = directory.path().join("terminal").join("credential.json");
    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &admin, &["join", &invite, "--name", "Ada"]);

    let (mut child, lines, _errors) = spawn_cli(
        &home,
        &terminal,
        &["login", "--server", &url, "--device-code"],
    );
    let line = lines
        .recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|_| panic!("the CLI prints a device code: {}", child.id()));
    assert!(
        line.starts_with(&format!("To sign in, open {url}/device?code=")),
        "the CLI names a one-step link for the Space and the code: {line}"
    );
    let code = line
        .split("/device?code=")
        .nth(1)
        .and_then(|rest| rest.split(" and approve").next())
        .expect("the line carries a code")
        .to_owned();
    assert!(
        line.contains(&format!("or enter code {code} under Settings → Account")),
        "the code can still be typed: {line}"
    );

    // The signed-in Admin approves the terminal from this one.
    let approved = run(&home, &admin, &["device", "approve", &code]);
    assert!(
        approved.contains("Approved a sign-in for Ada"),
        "{approved}"
    );

    let mut output = String::new();
    read_until(&lines, &mut output, "Waiting for approval...");
    // The saved credential arrives only after an authenticated command works.
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut exited = false;
    while Instant::now() < deadline {
        if child.try_wait().unwrap().is_some() {
            exited = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if !exited {
        let _ = child.kill();
        let _ = child.wait();
        panic!("the terminal sign-in did not finish: {output}");
    }
    let status = child.wait().unwrap();
    assert!(status.success(), "the terminal sign-in failed: {output}");
    assert!(
        std::fs::read_to_string(&terminal).unwrap().contains("Ada"),
        "the terminal saved its new credential"
    );
    // The device login did not replace the Admin's own credential.
    assert!(run(&home, &admin, &["whoami"]).contains("Account: Ada"));

    drop(server);
}

#[test]
fn a_cancelled_device_sign_in_keeps_the_saved_credential() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let admin = directory.path().join("admin").join("credential.json");
    let terminal = directory.path().join("terminal").join("credential.json");
    std::fs::create_dir_all(terminal.parent().unwrap()).unwrap();
    std::fs::write(&terminal, b"old credential bytes").unwrap();
    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &admin, &["join", &invite, "--name", "Ada"]);

    let (mut child, lines, _errors) = spawn_cli(
        &home,
        &terminal,
        &["login", "--server", &url, "--device-code"],
    );
    let _line = lines
        .recv_timeout(Duration::from_secs(10))
        .expect("the CLI prints a code");
    // Cancelling before approval leaves the old credential byte-for-byte.
    child.kill().unwrap();
    child.wait().unwrap();
    assert_eq!(
        std::fs::read(&terminal).unwrap(),
        b"old credential bytes",
        "a cancelled sign-in must not touch the saved credential"
    );

    drop(server);
}

#[test]
fn the_cli_refuses_an_ambiguous_user_and_takes_an_identifier() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let member_credential = directory.path().join("member").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let ada_id = field(&run(&home, &credential, &["whoami"]), "Id: ");

    let created = run(&home, &credential, &["invitation", "create"]);
    let link = created
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .unwrap_or_else(|| panic!("no invitation link:\n{created}"))
        .to_owned();
    // Eve's display name is Ada's identifier, so naming that identifier is
    // ambiguous: it is a display name and another User's identifier at once.
    run(
        &home,
        &member_credential,
        &["join", &link, "--name", &ada_id],
    );
    let eve_id = field(&run(&home, &member_credential, &["whoami"]), "Id: ");
    assert_ne!(ada_id, eve_id);

    // The command refuses to guess.
    let refused = cli(&home, &credential, &["user", "role", &ada_id, "admin"]);
    assert!(!refused.status.success(), "an ambiguous name is refused");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("the identifier") && stderr.contains("--id"),
        "{stderr}"
    );

    // A plain name still resolves, and --id reads an identifier.
    let changed = run(&home, &credential, &["user", "role", &eve_id, "admin"]);
    assert!(changed.contains("admin"), "{changed}");
    let changed = run(
        &home,
        &credential,
        &["user", "role", &eve_id, "member", "--id"],
    );
    assert!(changed.contains("member"), "{changed}");
    let list = run(&home, &credential, &["user", "list"]);
    assert!(list.contains("member"), "{list}");

    // Ada's credential still saves the Owner account, but the Space moved the
    // Space to Eve; whoami asks the Space instead of the saved answer.
    let moved = run(&home, &credential, &["user", "transfer", &eve_id, "--id"]);
    assert!(moved.contains("owner"), "{moved}");
    assert!(
        run(&home, &member_credential, &["whoami"]).contains("Role: owner"),
        "the new Owner reads its live role"
    );
    assert!(
        run(&home, &credential, &["whoami"]).contains("Role: admin"),
        "the former Owner reads its live role"
    );

    drop(server);
}

#[test]
fn a_device_code_sign_in_requires_a_server_when_none_is_saved() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("credential.json");
    let output = cli(&home, &credential, &["login", "--device-code"]);
    assert!(!output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stderr).contains("pass --server"),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn the_cli_invites_a_member_and_shows_roles() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let member_credential = directory.path().join("member").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);

    let who = run(&home, &credential, &["whoami"]);
    assert!(who.contains("Role: owner"), "{who}");
    let list = run(&home, &credential, &["user", "list"]);
    assert!(list.contains("owner") && list.contains("Ada"), "{list}");

    let created = run(&home, &credential, &["invitation", "create"]);
    let link = created
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .unwrap_or_else(|| panic!("no invitation link:\n{created}"))
        .to_owned();
    assert!(created.contains("Expires:"), "{created}");
    assert!(link.contains("/invite#"), "{link}");

    // The invited person joins from the same machine but its own credential.
    run(&home, &member_credential, &["join", &link, "--name", "Eve"]);
    let who = run(&home, &member_credential, &["whoami"]);
    assert!(who.contains("Role: member"), "{who}");
    let list = run(&home, &credential, &["user", "list"]);
    assert!(list.contains("member") && list.contains("Eve"), "{list}");

    // A Member cannot invite.
    let refused = cli(&home, &member_credential, &["invitation", "create"]);
    assert!(!refused.status.success(), "a Member invites no one");
    assert!(
        String::from_utf8_lossy(&refused.stderr).contains("Owner or an Admin"),
        "{}",
        String::from_utf8_lossy(&refused.stderr)
    );

    // The Owner makes the Member an Admin, and the invite works from there.
    let changed = run(&home, &credential, &["user", "role", "Eve", "admin"]);
    assert!(
        changed.contains("admin") && changed.contains("Eve"),
        "{changed}"
    );
    let created = run(&home, &member_credential, &["invitation", "create"]);
    assert!(created.contains("Invitation: "), "{created}");

    drop(server);
}

#[test]
fn the_cli_lists_revokes_and_keeps_invitations() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let member_credential = directory.path().join("member").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);

    let first = run(&home, &credential, &["invitation", "create"]);
    let first_link = first
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .unwrap_or_else(|| panic!("no invitation link:\n{first}"))
        .to_owned();
    let pending = run(&home, &credential, &["invitation", "list"]);
    assert!(pending.contains("expires"), "{pending}");
    let invitation_id = first_word(&pending);
    assert!(!invitation_id.is_empty(), "{pending}");

    // A new link leaves the pending one in place: both admit one User.
    let second = run(&home, &credential, &["invitation", "create"]);
    let second_link = second
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .unwrap_or_else(|| panic!("no replacement link:\n{second}"))
        .to_owned();
    let pending = run(&home, &credential, &["invitation", "list"]);
    assert_eq!(pending.trim().lines().count(), 2, "{pending}");
    let refused = cli(
        &home,
        &member_credential,
        &["join", &first_link, "--name", "Mallory"],
    );
    assert!(
        refused.status.success(),
        "the older link still admits one User"
    );
    run(
        &home,
        &member_credential,
        &["join", &second_link, "--name", "Eve"],
    );
    assert!(
        run(&home, &credential, &["invitation", "list"])
            .trim()
            .is_empty(),
        "both links are used up"
    );

    // A label shows in the list.
    run(
        &home,
        &credential,
        &["invitation", "create", "--for", "Ada's laptop"],
    );
    let pending = run(&home, &credential, &["invitation", "list"]);
    assert!(pending.contains(" for Ada's laptop "), "{pending}");
    let labeled_id = first_word(&pending);
    run(&home, &credential, &["invitation", "revoke", &labeled_id]);

    // A link made after the two Users' joins can be revoked; it then admits
    // no one.
    let third = run(&home, &credential, &["invitation", "create"]);
    let third_link = third
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .unwrap_or_else(|| panic!("no third link:\n{third}"))
        .to_owned();
    let pending = run(&home, &credential, &["invitation", "list"]);
    let revoke_id = first_word(&pending);
    run(&home, &credential, &["invitation", "revoke", &revoke_id]);
    assert!(
        run(&home, &credential, &["invitation", "list"])
            .trim()
            .is_empty(),
        "the revoked invitation is not pending"
    );
    let refused = cli(
        &home,
        &member_credential,
        &["join", &third_link, "--name", "Mallory"],
    );
    assert!(!refused.status.success(), "a revoked link admits no one");

    drop(server);
}

#[test]
fn diagnostics_prints_only_a_local_report() {
    let directory = tempfile::tempdir().expect("directory");
    let (_server, _url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");

    let text = run(&home, &credential, &["diagnostics"]);
    assert!(text.contains("# Neha diagnostics"), "{text}");
    assert!(text.contains("## Counts"), "{text}");
    assert!(text.contains("accounts: 1"), "{text}");
    assert!(text.contains("## Configuration"), "{text}");

    let json: serde_json::Value =
        serde_json::from_str(&run(&home, &credential, &["diagnostics", "--json"]))
            .expect("--json prints one JSON object");
    assert_eq!(json["report"], "neha-diagnostics/1");
    assert_eq!(json["counts"]["accounts"], 1);
    assert!(json["build"]["version"].is_string());
    assert!(!json.to_string().contains("correct horse battery"));
}

/// Runs the CLI with one more environment variable than the shared helper.
fn cli_env(
    home: &Path,
    credential: &Path,
    arguments: &[&str],
    variable: &str,
    value: &str,
) -> Output {
    Command::new(BIN)
        .args(arguments)
        .env("NEHA_HOME", home)
        .env("NEHA_CREDENTIAL", credential)
        .env("NEHA_PROVIDER_KEY", "sk-test")
        .env("NEHA_PASSWORD", PASSWORD)
        .env(variable, value)
        .output()
        .expect("neha runs")
}

#[test]
fn the_cli_lists_and_ends_its_other_session() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let this = directory.path().join("this").join("credential.json");
    let other = directory.path().join("other").join("credential.json");
    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &this, &["join", &invite, "--name", "Ada"]);
    run(&home, &other, &["login", "--name", "Ada", "--server", &url]);

    let listed = run(&home, &this, &["session", "list"]);
    let lines = listed.lines().collect::<Vec<_>>();
    assert_eq!(lines.len(), 2, "{listed}");
    assert!(
        lines
            .iter()
            .any(|line| line.starts_with("* ") && line.contains("cli")),
        "the calling session is marked: {listed}"
    );
    let other_id = lines
        .iter()
        .find(|line| !line.starts_with("* "))
        .and_then(|line| line.split_whitespace().next())
        .expect("the other session is listed")
        .to_owned();
    run(&home, &this, &["session", "revoke", &other_id]);
    let listed = run(&home, &this, &["session", "list"]);
    assert_eq!(listed.lines().count(), 1, "{listed}");

    // The removed client is refused on its next command, and the refusal
    // names the ended session rather than reading as an outage.
    let refused = cli(&home, &other, &["whoami"]);
    assert!(!refused.status.success(), "the removed session is refused");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("the session has ended; run `neha login`"),
        "stderr: {stderr}"
    );

    drop(server);
}

#[test]
fn a_wrong_password_names_the_password_not_an_ended_session() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("credential.json");
    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(&home, &credential, &["logout"]);

    // A sign-in that fails is refused for its own reason: the hint belongs to
    // a session that ended, not to an attempt that never had one.
    let refused = cli_command(&home, &credential)
        .args(["login", "--name", "Ada", "--server", &url])
        .env("NEHA_PASSWORD", "the wrong password")
        .output()
        .expect("neha runs");
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("invalid credentials"),
        "the Space's own refusal survives: {stderr}"
    );
    assert!(
        !stderr.contains("the session has ended"),
        "a failed sign-in is not an ended session: {stderr}"
    );

    drop(server);
}

#[test]
fn the_cli_signs_out_and_out_everywhere() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let first = directory.path().join("first").join("credential.json");
    let second = directory.path().join("second").join("credential.json");
    let third = directory.path().join("third").join("credential.json");
    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &first, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &second,
        &["login", "--name", "Ada", "--server", &url],
    );
    run(&home, &third, &["login", "--name", "Ada", "--server", &url]);

    // Signing out ends this client and leaves the other two.
    run(&home, &first, &["logout"]);
    assert!(!first.exists(), "signing out removes the saved credential");
    assert!(run(&home, &second, &["whoami"]).contains("Account: Ada"));
    assert!(run(&home, &third, &["whoami"]).contains("Account: Ada"));

    // Signing out everywhere ends the other clients too.
    run(&home, &second, &["logout", "--all"]);
    assert!(
        !second.exists(),
        "signing out everywhere removes this credential"
    );
    let refused = cli(&home, &third, &["whoami"]);
    assert!(
        !refused.status.success(),
        "logout --all ended the other session, not only the caller's"
    );
    // An ended session names itself rather than reading as an outage, over
    // HTTP and over the command socket.
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("the session has ended; run `neha login`"),
        "{stderr}"
    );
    let refused = cli(&home, &third, &["user", "list"]);
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("the session has ended; run `neha login`"),
        "{stderr}"
    );
    // A File request carries the session too, and names its end the same way.
    let refused = cli(
        &home,
        &third,
        &["file", "get", &neha::id::Id::new().to_string()],
    );
    assert!(!refused.status.success());
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("the session has ended; run `neha login`"),
        "{stderr}"
    );

    // A credential the Space already ended must still be removable.
    run(&home, &third, &["logout"]);
    assert!(
        !third.exists(),
        "a revoked credential can be signed out and removed"
    );

    drop(server);
}

/// Returns the `vault list` row of one entry.
fn vault_row(listed: &str, entry: &str) -> String {
    listed
        .lines()
        .find(|line| line.starts_with(&format!("{entry}  ")))
        .unwrap_or_else(|| panic!("Vault entry {entry} is listed:\n{listed}"))
        .to_owned()
}

#[test]
fn the_cli_saves_lists_and_removes_a_vault_entry() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    assert!(
        run(&home, &credential, &["vault", "list"])
            .trim()
            .is_empty(),
        "a fresh Vault lists no entry"
    );

    // Without a terminal, the value must come from the environment; a prompt
    // would read nothing.
    let refused = cli(
        &home,
        &credential,
        &[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ],
    );
    assert!(!refused.status.success(), "a Vault value needs a source");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("NEHA_VAULT_VALUE"), "{stderr}");

    // Only a secret can be saved in this build.
    let refused = cli_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &[
            "vault",
            "set",
            "login",
            "site-login",
            "--label",
            "Login",
            "--hint",
            "Use it",
        ],
    );
    assert!(!refused.status.success(), "a login entry is not available");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("secret"), "{stderr}");

    let saved = run_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ],
    );
    let entry = first_word(&field(&saved, "Saved Vault entry "));
    assert!(!entry.is_empty(), "{saved}");
    assert!(
        !saved.contains(VAULT_VALUE),
        "the saved output never carries the value: {saved}"
    );

    // The listing shows the metadata and the Bots that may use the entry, and
    // no value.
    let listed = run(&home, &credential, &["vault", "list"]);
    let row = listed
        .lines()
        .find(|line| line.starts_with(&format!("{entry}  ")))
        .unwrap_or_else(|| panic!("the saved entry is listed:\n{listed}"));
    for shown in ["Deploy key", "secret", "Use it for deploys", "bots all"] {
        assert!(row.contains(shown), "the row names {shown}: {row}");
    }
    assert!(!listed.contains(VAULT_VALUE), "{listed}");
    assert!(
        run(&home, &credential, &["vault", "requests"])
            .trim()
            .is_empty(),
        "a saved entry is no pending request"
    );

    let removed = run(&home, &credential, &["vault", "remove", &entry]);
    assert_eq!(
        removed.trim(),
        format!("Removed Vault entry {entry}."),
        "{removed}"
    );
    assert!(
        run(&home, &credential, &["vault", "list"])
            .trim()
            .is_empty(),
        "the removed entry is gone"
    );

    // A removed entry cannot be removed again, and an id that names no request
    // cannot be answered.
    let refused = cli(&home, &credential, &["vault", "remove", &entry]);
    assert!(
        !refused.status.success(),
        "a removed entry is not removed again"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("no such Vault entry"), "{stderr}");
    let refused = cli_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &["vault", "submit", &entry],
    );
    assert!(
        !refused.status.success(),
        "a request that ended is no request"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("not waiting"), "{stderr}");

    drop(server);
}

#[test]
fn the_cli_changes_a_password_and_keeps_this_session() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let first = directory.path().join("first").join("credential.json");
    let second = directory.path().join("second").join("credential.json");
    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &first, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &second,
        &["login", "--name", "Ada", "--server", &url],
    );

    let changed = cli_env(
        &home,
        &first,
        &["password"],
        "NEHA_NEW_PASSWORD",
        "a much better password",
    );
    assert!(
        changed.status.success(),
        "stdout: {}\nstderr: {}",
        String::from_utf8_lossy(&changed.stdout),
        String::from_utf8_lossy(&changed.stderr)
    );
    assert!(
        run(&home, &first, &["whoami"]).contains("Account: Ada"),
        "the client that changed the password stays signed in"
    );
    let refused = cli(&home, &second, &["whoami"]);
    assert!(!refused.status.success(), "the other client is signed out");

    // The old password no longer signs in; the new one does.
    let mut old = Command::new(BIN);
    old.args(["login", "--name", "Ada", "--server", &url])
        .env("NEHA_HOME", &home)
        .env(
            "NEHA_CREDENTIAL",
            directory.path().join("old").join("credential.json"),
        )
        .env("NEHA_PASSWORD", PASSWORD)
        .env("NEHA_PROVIDER_KEY", "sk-test");
    let old = old.output().expect("neha runs");
    assert!(!old.status.success(), "the old password is refused");
    let third = directory.path().join("third").join("credential.json");
    let new = Command::new(BIN)
        .args(["login", "--name", "Ada", "--server", &url])
        .env("NEHA_HOME", &home)
        .env("NEHA_CREDENTIAL", &third)
        .env("NEHA_PASSWORD", "a much better password")
        .env("NEHA_PROVIDER_KEY", "sk-test")
        .output()
        .expect("neha runs");
    assert!(
        new.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&new.stderr)
    );

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_credential_request_resumes_after_a_vault_submit() {
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "request_credential",
        serde_json::json!({
            "label": "Deploy key",
            "purpose": "Deploy the site",
            "kind": "secret",
            "name": "site-api-key",
        }),
    );
    script.say("The deploy key is saved.");

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));
    let chat = field(&created, "Chat:");

    // Without a terminal, the send shows the card and exits with the ids to
    // answer the request from a script.
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "deploy the site"],
    );
    assert!(sent.contains("Deploy key"), "{sent}");
    assert!(sent.contains("Deploy the site"), "{sent}");
    let (run_id, request) = waiting_credential(&sent);
    assert!(!sent.contains(VAULT_VALUE), "{sent}");

    // The pending request lists the Bot, the Chat, the label, and the purpose.
    let requests = run(&home, &credential, &["vault", "requests"]);
    let row = requests
        .lines()
        .find(|line| line.starts_with(&format!("{request}  ")))
        .unwrap_or_else(|| panic!("the pending request is listed:\n{requests}"));
    for shown in [
        format!("bot {bot}"),
        format!("chat {chat}"),
        "Deploy key".to_owned(),
        "Deploy the site".to_owned(),
    ] {
        assert!(row.contains(&shown), "the request row shows {shown}: {row}");
    }
    assert!(
        run(&home, &credential, &["vault", "list"])
            .trim()
            .is_empty(),
        "asking for a credential saves no entry"
    );

    // Answering the request saves the entry the Bot may use and resumes the
    // run, which finishes with the Bot's next Message.
    let submitted = run_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &["vault", "submit", &request],
    );
    let entry = first_word(&field(&submitted, "Saved Vault entry "));
    assert!(!entry.is_empty(), "{submitted}");
    assert!(
        submitted.contains(&format!("for request {request}")),
        "{submitted}"
    );
    assert!(
        submitted.contains(&format!("run {run_id} continues")),
        "{submitted}"
    );
    assert!(!submitted.contains(VAULT_VALUE), "{submitted}");
    wait_for_run_status(&home, &credential, &run_id, "succeeded");
    let read = run(&home, &credential, &["chat", "read", &chat]);
    assert!(read.contains("The deploy key is saved."), "{read}");
    assert!(!read.contains(VAULT_VALUE), "{read}");
    assert!(
        run(&home, &credential, &["vault", "requests"])
            .trim()
            .is_empty(),
        "an answered request is gone"
    );

    // The entry is the Bot's alone, and its purpose became the hint.
    let listed = run(&home, &credential, &["vault", "list"]);
    let row = listed
        .lines()
        .find(|line| line.starts_with(&format!("{entry}  ")))
        .unwrap_or_else(|| panic!("the submitted entry is listed:\n{listed}"));
    for shown in [
        "Deploy key".to_owned(),
        "secret".to_owned(),
        "Deploy the site".to_owned(),
        format!("bots {bot}"),
    ] {
        assert!(row.contains(&shown), "the entry row shows {shown}: {row}");
    }
    assert!(!listed.contains(VAULT_VALUE), "{listed}");

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_waiting_run_is_stopped_from_the_cli() {
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "request_credential",
        serde_json::json!({
            "label": "Deploy key",
            "purpose": "Deploy the site",
            "kind": "secret",
            "name": "site-api-key",
        }),
    );
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let chat = field(&created, "Chat:");

    // Without a terminal, the send names the Run it left waiting on a
    // credential, so a script can stop it by that id.
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "deploy the site"],
    );
    let (run_id, request) = waiting_credential(&sent);
    assert!(
        sent.contains(&format!("run {run_id} is waiting")),
        "the send names its waiting run:\n{sent}"
    );

    // The stop records the stopped end and prints it.
    let stopped = run(&home, &credential, &["run", "stop", &run_id]);
    assert_eq!(
        stopped.trim(),
        format!("Stopped run {run_id} (cancelled)."),
        "{stopped}"
    );
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(
        shown.starts_with(&format!("Run {run_id}: cancelled")),
        "{shown}"
    );

    // The credential request no longer waits, so its answer is refused.
    let refused = cli_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &["vault", "submit", &request],
    );
    assert!(
        !refused.status.success(),
        "a stopped run's credential cannot be submitted:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&refused.stdout),
        String::from_utf8_lossy(&refused.stderr)
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("not waiting") || stderr.contains("no longer waiting"),
        "the refusal names the stopped request: {stderr}"
    );
    assert!(
        run(&home, &credential, &["vault", "requests"])
            .trim()
            .is_empty(),
        "the stopped run's request is not listed"
    );
    // The refused answers wrote no second end: the Run still reads stopped,
    // and a second stop answers the same way.
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(
        shown.starts_with(&format!("Run {run_id}: cancelled")),
        "{shown}"
    );
    let again = run(&home, &credential, &["run", "stop", &run_id]);
    assert_eq!(
        again.trim(),
        format!("Stopped run {run_id} (cancelled)."),
        "{again}"
    );

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_terminal_chat_send_asks_for_a_credential_value() {
    if !tty_available() {
        eprintln!("skipping the TTY credential test: script(1) is not available");
        return;
    }
    let (base, script, provider_task) = scripted_provider().await;
    script.call(
        "request_credential",
        serde_json::json!({
            "label": "Deploy key",
            "purpose": "Deploy the site",
            "kind": "secret",
            "name": "site-api-key",
        }),
    );
    script.say("The deploy key is saved.");

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));
    let chat = field(&created, "Chat:");

    let mut tty = TtyCli::spawn(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "deploy the site"],
    );
    // The card names the request's label and purpose before the hidden prompt
    // asks for the value.
    let card = tty.expect_containing("Credential request ");
    assert!(card.contains("Deploy key"), "{card}");
    let purpose = tty.expect_containing("purpose: ");
    assert!(purpose.contains("Deploy the site"), "{purpose}");
    tty.answer(VAULT_VALUE);
    let (ok, output) = tty.finish();
    assert!(ok, "the interactive send must finish:\n{output}");
    assert!(
        output.contains("Value for Deploy key: "),
        "the prompt hides the value:\n{output}"
    );
    assert!(
        output.contains("The deploy key is saved."),
        "the run resumes after the prompt:\n{output}"
    );

    // The saved entry is the Bot's, and no Chat Message carries the value.
    let listed = run(&home, &credential, &["vault", "list"]);
    assert!(listed.contains(&format!("bots {bot}")), "{listed}");
    assert!(!listed.contains(VAULT_VALUE), "{listed}");
    let read = run(&home, &credential, &["chat", "read", &chat]);
    assert!(read.contains("The deploy key is saved."), "{read}");
    assert!(!read.contains(VAULT_VALUE), "{read}");

    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_user_searches_the_record_from_the_cli() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential: PathBuf = directory.path().join("session").join("credential.json");
    let (provider, provider_task) = fake_provider().await;

    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &provider,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = field(&created, "Created Bot ")
        .split_whitespace()
        .next()
        .unwrap()
        .to_owned();
    let chat = field(&created, "Chat:");
    let sent = run(
        &home,
        &credential,
        &["chat", "send", "--bot", &bot, "the budget is approved"],
    );
    assert!(sent.contains("Hello from fake"), "{sent}");
    // A second Bot and its Chat hold the word too, so a Chat narrowing can
    // leave a match out.
    let other = run(&home, &credential, &["bot", "create", "Quill"]);
    let other_chat = field(&other, "Chat:");
    let other_sent = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &other_chat,
            "the budget note is elsewhere",
        ],
    );
    assert!(other_sent.contains("Hello from fake"), "{other_sent}");
    let sheet = directory.path().join("budget.csv");
    std::fs::write(&sheet, "a,b\n").unwrap();
    run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--chat",
            &chat,
            "--file",
            sheet.to_str().unwrap(),
            "read the budget sheet",
        ],
    );

    // The answer groups what the record holds, and says where each result is.
    let found = run(&home, &credential, &["search", "budget"]);
    assert!(found.contains("Messages"), "{found}");
    assert!(found.contains("the budget is approved"), "{found}");
    assert!(found.contains(&format!("in Chat {chat}")), "{found}");
    assert!(found.contains("Files"), "{found}");
    assert!(found.contains("budget.csv"), "{found}");

    // The words no Message carries find nothing.
    assert_eq!(
        run(&home, &credential, &["search", "xyzzy"]).trim(),
        "No matches."
    );

    // A Bot narrowing searches that Bot's Chat; a range ending before the
    // record holds nothing; a File narrowing holds only Messages with a File.
    let narrowed = run(&home, &credential, &["search", "budget", "--bot", &bot]);
    assert!(narrowed.contains("the budget is approved"), "{narrowed}");
    let early = run(
        &home,
        &credential,
        &["search", "budget", "--until", "2000-01-01T00:00:00Z"],
    );
    assert_eq!(early.trim(), "No matches.");
    let files = run(&home, &credential, &["search", "budget", "--file"]);
    assert!(!files.contains("the budget is approved"), "{files}");
    assert!(files.contains("budget.csv"), "{files}");

    // A Chat narrowing holds one Chat's record, and a widening that already
    // holds every match answers the same page.
    let scoped = run(&home, &credential, &["search", "budget", "--chat", &chat]);
    assert!(scoped.contains("the budget is approved"), "{scoped}");
    assert!(!scoped.contains("the budget note is elsewhere"), "{scoped}");
    let widened = run(&home, &credential, &["search", "budget", "--older"]);
    assert_eq!(
        widened.trim(),
        found.trim(),
        "a complete page reads the same"
    );
    assert!(!widened.contains("Older matches exist"), "{widened}");
    let from_beginning = run(
        &home,
        &credential,
        &["search", "budget", "--since", "2000-01-01T00:00:00Z"],
    );
    assert!(
        from_beginning.contains("the budget is approved"),
        "a range that reaches back to the beginning holds every match:\n{from_beginning}"
    );

    // A filter the command cannot read is refused before it reaches the Space.
    let refused = cli(
        &home,
        &credential,
        &["search", "budget", "--since", "yesterday"],
    );
    assert!(!refused.status.success());
    assert!(String::from_utf8_lossy(&refused.stderr).contains("RFC 3339"));
    drop(server);
    provider_task.abort();
}

#[test]
fn the_cli_edits_a_vault_entry() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let member = directory.path().join("member").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let first_bot = first_word(&field(&created, "Created Bot "));
    let created = run(&home, &credential, &["bot", "create", "Writer"]);
    let second_bot = first_word(&field(&created, "Created Bot "));

    let saved = run_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ],
    );
    let entry = first_word(&field(&saved, "Saved Vault entry "));
    assert_eq!(
        vault_row(&run(&home, &credential, &["vault", "list"]), &entry),
        format!("{entry}  Deploy key  secret  Use it for deploys  bots all  never used")
    );

    // A label edit changes only the label.
    let edited = run(
        &home,
        &credential,
        &["vault", "edit", &entry, "--label", "Deploy key v2"],
    );
    assert_eq!(
        edited.trim(),
        format!("Updated Vault entry {entry}."),
        "{edited}"
    );
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    for shown in ["Deploy key v2", "Use it for deploys", "bots all"] {
        assert!(row.contains(shown), "the row names {shown}: {row}");
    }

    // A hint edit leaves the label alone.
    run(
        &home,
        &credential,
        &["vault", "edit", &entry, "--hint", "Use it for releases"],
    );
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    for shown in ["Deploy key v2", "Use it for releases", "bots all"] {
        assert!(row.contains(shown), "the row names {shown}: {row}");
    }

    // --bot offers the entry to the named Bots alone, and repeating it names
    // more than one.
    run(
        &home,
        &credential,
        &[
            "vault",
            "edit",
            &entry,
            "--bot",
            &first_bot,
            "--bot",
            &second_bot,
        ],
    );
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(
        row.contains(&format!("bots {first_bot},{second_bot}")),
        "the row names the chosen Bots: {row}"
    );

    // --all-bots offers it to every Bot again.
    run(&home, &credential, &["vault", "edit", &entry, "--all-bots"]);
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(row.contains("bots all"), "the row names every Bot: {row}");

    // An edit that names no change is refused and changes nothing.
    let refused = cli(&home, &credential, &["vault", "edit", &entry]);
    assert!(!refused.status.success(), "an empty edit is refused");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("--label") && stderr.contains("--bot"),
        "{stderr}"
    );
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(row.contains("Deploy key v2"), "{row}");
    assert!(row.contains("bots all"), "{row}");

    // --all-bots and --bot answer the same question two ways.
    let refused = cli(
        &home,
        &credential,
        &["vault", "edit", &entry, "--all-bots", "--bot", &first_bot],
    );
    assert!(
        !refused.status.success(),
        "--all-bots and --bot are refused together"
    );

    // An entry Ada does not hold is not found: an unknown id and another
    // User's entry answer the same way.
    let unknown = neha::id::Id::new().to_string();
    let refused = cli(
        &home,
        &credential,
        &["vault", "edit", &unknown, "--label", "x"],
    );
    assert!(!refused.status.success(), "an unknown entry is not found");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("no such Vault entry"), "{stderr}");

    let created = run(&home, &credential, &["invitation", "create"]);
    let link = created
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .unwrap_or_else(|| panic!("no invitation link:\n{created}"))
        .to_owned();
    run(&home, &member, &["join", &link, "--name", "Eve"]);
    let refused = cli(
        &home,
        &member,
        &["vault", "edit", &entry, "--label", "not mine"],
    );
    assert!(
        !refused.status.success(),
        "another User's entry is not found"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("no such Vault entry"), "{stderr}");
    // A refused edit changed nothing.
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(row.contains("Deploy key v2"), "{row}");
    assert!(row.contains("Use it for releases"), "{row}");
    assert!(row.contains("bots all"), "{row}");

    drop(server);
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cli_replaces_a_vault_value() {
    const OLD_VALUE: &str = "deploy-key-old-123456";
    const NEW_VALUE: &str = "rotated-key-9f2c";
    let (base, script, provider_task) = scripted_provider().await;
    // Each run prints the variable its action received. The second run also
    // prints the value's length, so the test can tell which value arrived
    // without either value being printed by the CLI.
    script.call(
        "shell",
        serde_json::json!({"command": "printf %s \"$SITE_API_KEY\""}),
    );
    script.say("The old key worked.");
    script.call(
        "shell",
        serde_json::json!({"command": "printf '%s %s' \"$SITE_API_KEY\" \"${#SITE_API_KEY}\""}),
    );
    script.say("The new key worked.");

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let chat = field(&created, "Chat:");

    let saved = run_with_vault_value(
        &home,
        &credential,
        OLD_VALUE,
        &[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ],
    );
    let entry = first_word(&field(&saved, "Saved Vault entry "));

    // The saved value reaches the Bot's shell, and the recorded output carries
    // its redaction instead.
    let first = cli(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "use the key"],
    );
    assert!(
        first.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let first_stdout = String::from_utf8_lossy(&first.stdout);
    assert!(
        first_stdout.contains("The old key worked."),
        "{first_stdout}"
    );
    assert!(
        !first_stdout.contains(OLD_VALUE),
        "a reply never carries the value: {first_stdout}"
    );
    let first_run = first_word(&field(&first_stdout, "run "));
    let shown = run(&home, &credential, &["run", "show", &first_run]);
    assert!(
        shown.contains("[redacted]"),
        "the action's value is redacted: {shown}"
    );
    assert!(!shown.contains(OLD_VALUE), "{shown}");

    // The replacement prints neither value and keeps the entry's metadata.
    let replaced =
        cli_with_vault_value(&home, &credential, NEW_VALUE, &["vault", "replace", &entry]);
    assert!(
        replaced.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&replaced.stderr)
    );
    let stdout = String::from_utf8_lossy(&replaced.stdout);
    let stderr = String::from_utf8_lossy(&replaced.stderr);
    assert_eq!(
        stdout.trim(),
        format!("Replaced the value of Vault entry {entry}."),
        "{stdout}"
    );
    for value in [NEW_VALUE, OLD_VALUE] {
        assert!(
            !stdout.contains(value) && !stderr.contains(value),
            "no output prints the value {value:?}: {stdout}{stderr}"
        );
    }
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(row.contains("Deploy key"), "{row}");
    assert!(row.contains("bots all"), "{row}");

    // The next action carries the new value: its recorded output is scrubbed,
    // and what remains is the new value's length, not the old one's.
    let second = cli(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "use the new key"],
    );
    assert!(
        second.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let second_stdout = String::from_utf8_lossy(&second.stdout);
    let second_stderr = String::from_utf8_lossy(&second.stderr);
    assert!(
        second_stdout.contains("The new key worked."),
        "{second_stdout}"
    );
    for value in [NEW_VALUE, OLD_VALUE] {
        assert!(
            !second_stdout.contains(value) && !second_stderr.contains(value),
            "a reply never carries the value {value:?}: {second_stdout}{second_stderr}"
        );
    }
    let second_run = first_word(&field(&second_stdout, "run "));
    let shown = run(&home, &credential, &["run", "show", &second_run]);
    assert!(
        shown.contains(&format!("[redacted] {}", NEW_VALUE.len())),
        "the new value arrived and was redacted: {shown}"
    );
    assert!(!shown.contains(NEW_VALUE), "{shown}");
    assert!(!shown.contains(OLD_VALUE), "{shown}");

    // A replacement for an entry the caller does not hold is not found.
    let unknown = neha::id::Id::new().to_string();
    let refused = cli_with_vault_value(
        &home,
        &credential,
        NEW_VALUE,
        &["vault", "replace", &unknown],
    );
    assert!(
        !refused.status.success(),
        "an unknown entry is not replaced"
    );
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("not found"), "{stderr}");
    drop(server);
    provider_task.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn an_unreadable_vault_entry_needs_attention_until_its_value_is_replaced() {
    const NEW_VALUE: &str = "rotated-key-9f2c";
    let (base, script, provider_task) = scripted_provider().await;
    // The one run in this test asks for the repaired value: the action prints
    // the variable and its length, so the test can tell the value arrived
    // without any command printing it.
    script.call(
        "shell",
        serde_json::json!({"command": "printf '%s %s' \"$SITE_API_KEY\" \"${#SITE_API_KEY}\""}),
    );
    script.say("The repaired key worked.");

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let chat = field(&created, "Chat:");

    let saved = run_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ],
    );
    let entry = first_word(&field(&saved, "Saved Vault entry "));

    // A readable entry prints without a marker.
    let row = vault_row(&run(&home, &credential, &["vault", "list"]), &entry);
    assert!(!row.contains("needs attention"), "{row}");

    // Stop the Space so its home lock is free, then corrupt the row its record
    // names: the metadata still lists the entry, but the value cannot open.
    let port = space_port(&url);
    drop(server);
    {
        use sqlx::Connection as _;

        let resolved = neha_space::Home::resolve(&home).expect("the test home resolves");
        let mut connection =
            sqlx::SqliteConnection::connect(resolved.db_path().to_string_lossy().as_ref())
                .await
                .expect("the record opens");
        sqlx::query("UPDATE vault_values SET ciphertext = x'00' WHERE entry = ?")
            .bind(&entry)
            .execute(&mut connection)
            .await
            .expect("the stored value is corrupted");
        connection.close().await.expect("the record closes");
    }
    let (server, _url, _invite) = serve_on(&home, port);

    // The listing marks the entry as needing attention and still prints its
    // metadata; no value or reason appears.
    let listed = run(&home, &credential, &["vault", "list"]);
    let row = vault_row(&listed, &entry);
    for shown in [
        "Deploy key",
        "secret",
        "Use it for deploys",
        "bots all",
        "needs attention",
    ] {
        assert!(row.contains(shown), "the row names {shown}: {row}");
    }
    assert!(!listed.contains(VAULT_VALUE), "{listed}");

    // Replacing the value repairs the entry.
    let replaced =
        cli_with_vault_value(&home, &credential, NEW_VALUE, &["vault", "replace", &entry]);
    assert!(
        replaced.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&replaced.stderr)
    );
    let stdout = String::from_utf8_lossy(&replaced.stdout);
    let stderr = String::from_utf8_lossy(&replaced.stderr);
    assert_eq!(
        stdout.trim(),
        format!("Replaced the value of Vault entry {entry}."),
        "{stdout}"
    );
    assert!(
        !stdout.contains(NEW_VALUE) && !stderr.contains(NEW_VALUE),
        "no output prints the new value: {stdout}{stderr}"
    );
    let listed = run(&home, &credential, &["vault", "list"]);
    let row = vault_row(&listed, &entry);
    assert!(
        !row.contains("needs attention"),
        "the replacement clears the marker: {row}"
    );
    assert!(!listed.contains(NEW_VALUE), "{listed}");

    // The next action carries the repaired value, and the record scrubs it.
    let sent = cli(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "use the key"],
    );
    assert!(
        sent.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&sent.stderr)
    );
    let sent_stdout = String::from_utf8_lossy(&sent.stdout);
    let sent_stderr = String::from_utf8_lossy(&sent.stderr);
    assert!(
        sent_stdout.contains("The repaired key worked."),
        "{sent_stdout}"
    );
    assert!(
        !sent_stdout.contains(NEW_VALUE) && !sent_stderr.contains(NEW_VALUE),
        "no output prints the repaired value: {sent_stdout}{sent_stderr}"
    );
    let run_id = first_word(&field(&sent_stdout, "run "));
    let shown = run(&home, &credential, &["run", "show", &run_id]);
    assert!(
        shown.contains(&format!("[redacted] {}", NEW_VALUE.len())),
        "the repaired value arrived and was redacted: {shown}"
    );
    assert!(!shown.contains(NEW_VALUE), "{shown}");
    assert!(!shown.contains(VAULT_VALUE), "{shown}");

    drop(server);
    provider_task.abort();
}

/// Returns the record's latest `neha.vault.used` event for one Vault entry.
///
/// The event's timestamp is what a listing's last-use column derives from, so
/// the test can assert the CLI shows the record's own fact. The store is opened
/// for reading only; the running Space keeps the home lock.
async fn recorded_vault_use(home: &Path, entry: &str) -> neha::record::Event {
    let home = neha_space::Home::resolve(home).expect("the test home resolves");
    let store = neha_space::store::Store::open(&home)
        .await
        .expect("the record opens for reading");
    let page = store
        .events_from(neha::seq::Seq::ZERO, 10_000)
        .await
        .expect("the record reads");

    page.events
        .into_iter()
        .rev()
        .find(|event| {
            event.kind == neha::record::EventKind::VaultUsed
                && event.data["entry"].as_str() == Some(entry)
        })
        .unwrap_or_else(|| panic!("the record holds a Vault use for entry {entry}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn the_cli_shows_a_vault_entry_never_used_then_its_last_use() {
    let (base, script, provider_task) = scripted_provider().await;
    // The Bot's one action reads the entry; the recorded output keeps only its
    // redaction.
    script.call(
        "shell",
        serde_json::json!({"command": "printf %s \"$SITE_API_KEY\""}),
    );
    script.say("The key was used.");

    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (server, _url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    run(
        &home,
        &credential,
        &[
            "provider",
            "add",
            "--base-url",
            &base,
            "--model",
            "test-model",
        ],
    );
    let created = run(&home, &credential, &["bot", "create", "Scout"]);
    let bot = first_word(&field(&created, "Created Bot "));
    let chat = field(&created, "Chat:");

    let saved = run_with_vault_value(
        &home,
        &credential,
        VAULT_VALUE,
        &[
            "vault",
            "set",
            "secret",
            "site-api-key",
            "--label",
            "Deploy key",
            "--hint",
            "Use it for deploys",
        ],
    );
    let entry = first_word(&field(&saved, "Saved Vault entry "));

    // A fresh entry was never used, and the row still shows its metadata.
    let listed = run(&home, &credential, &["vault", "list"]);
    let row = vault_row(&listed, &entry);
    assert!(
        row.ends_with("never used"),
        "a fresh entry says it was never used: {row}"
    );
    assert!(!row.contains("last used"), "{row}");
    assert!(!listed.contains(VAULT_VALUE), "{listed}");

    // A Bot action carries the entry: the Space records the use, and the
    // listing names the record's instant and the Bot's current name.
    let sent = cli(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat, "use the key"],
    );
    assert!(
        sent.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&sent.stderr)
    );
    let sent_stdout = String::from_utf8_lossy(&sent.stdout);
    assert!(sent_stdout.contains("The key was used."), "{sent_stdout}");
    assert!(
        !sent_stdout.contains(VAULT_VALUE),
        "a reply never carries the value: {sent_stdout}"
    );

    let recorded = recorded_vault_use(&home, &entry).await;
    assert_eq!(
        recorded.data["bot"].as_str(),
        Some(bot.as_str()),
        "the recorded use names the Bot"
    );
    let listed = run(&home, &credential, &["vault", "list"]);
    let row = vault_row(&listed, &entry);
    assert_eq!(
        row,
        format!(
            "{entry}  Deploy key  secret  Use it for deploys  bots all  last used {} by Scout",
            recorded.at
        ),
        "the row names the recorded instant and the Bot's current name"
    );
    assert!(!listed.contains(VAULT_VALUE), "{listed}");

    // Reading the same record again shows the same use.
    let again = run(&home, &credential, &["vault", "list"]);
    assert_eq!(vault_row(&again, &entry), row);

    drop(server);
    provider_task.abort();
}

// The screen's control paths on the terminal: releasing a screen a User holds,
// and answering a Bot's takeover request. These tests serve a fake Space over
// the command socket, so they need no worker or desktop.

/// What a fake Space answers one command with.
type FakeAnswer = Result<serde_json::Value, (neha::error::ErrorCode, String)>;

/// Starts a fake Space that serves the CLI's command socket from `answer`.
///
/// Returns its origin, the commands it received in order, and its task.
fn fake_space(
    answer: impl Fn(neha::surface::CommandCall) -> FakeAnswer + Send + Sync + 'static,
) -> (
    String,
    Arc<Mutex<Vec<neha::surface::CommandCall>>>,
    tokio::task::JoinHandle<()>,
) {
    use futures_util::{SinkExt as _, StreamExt as _};
    use neha::surface::{ClientFrame, PROTOCOL_VERSION, ServerFrame};
    use tokio_tungstenite::tungstenite::Message;

    let answer = Arc::new(answer);
    let commands = Arc::new(Mutex::new(Vec::new()));
    let recorded = Arc::clone(&commands);
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let listener = tokio::net::TcpListener::from_std(listener).unwrap();
    let address = listener.local_addr().unwrap();
    let task = tokio::spawn(async move {
        loop {
            let Ok((stream, _)) = listener.accept().await else {
                break;
            };
            let answer = Arc::clone(&answer);
            let recorded = Arc::clone(&recorded);
            tokio::spawn(async move {
                let Ok(mut socket) = tokio_tungstenite::accept_async(stream).await else {
                    return;
                };
                while let Some(Ok(message)) = socket.next().await {
                    let Message::Text(text) = message else {
                        continue;
                    };
                    let Ok(frame) = serde_json::from_str::<ClientFrame>(&text) else {
                        continue;
                    };
                    match frame {
                        ClientFrame::Hello { .. } => {
                            let greeting = ServerFrame::Hello {
                                version: PROTOCOL_VERSION,
                                capabilities: Vec::new(),
                                release: None,
                            };
                            let text = serde_json::to_string(&greeting).unwrap();
                            let _ = socket.send(Message::Text(text.into())).await;
                        }
                        ClientFrame::Command { id, command } => {
                            recorded.lock().unwrap().push(command.clone());
                            let reply = match answer(command) {
                                Ok(result) => ServerFrame::Confirmed { id, result },
                                Err((code, message)) => ServerFrame::Error {
                                    id: Some(id),
                                    code,
                                    message,
                                },
                            };
                            let text = serde_json::to_string(&reply).unwrap();
                            if socket.send(Message::Text(text.into())).await.is_err() {
                                break;
                            }
                        }
                        ClientFrame::Subscribe { .. } => {}
                    }
                }
            });
        }
    });

    (format!("http://{address}"), commands, task)
}

/// Writes the credential that points the CLI at one fake Space.
fn fake_credential(directory: &Path, url: &str) -> PathBuf {
    let path = directory.join("credential.json");
    let credential = neha_app::client::Credential {
        url: url.to_owned(),
        token: "token".to_owned(),
        account: neha_app::client::SignedIn {
            id: neha::id::Id::new(),
            display_name: "Ada".to_owned(),
            is_admin: false,
            role: None,
        },
        space_id: None,
        address: None,
    };
    std::fs::write(&path, serde_json::to_vec(&credential).unwrap()).unwrap();

    path
}

/// A run view a fake Space serves while the run stands aside.
fn waiting_run_view(
    run: neha::id::Id,
    bot: neha::id::Id,
    waiting: serde_json::Value,
) -> serde_json::Value {
    serde_json::json!({
        "id": run,
        "bot": bot,
        "status": "waiting",
        "approval": null,
        "waiting": waiting,
        "steps": [],
        "actions": [],
    })
}

/// A finished run view with its reply Message.
fn finished_run_view(run: neha::id::Id, reply: neha::id::Id) -> serde_json::Value {
    serde_json::json!({
        "id": run,
        "status": "succeeded",
        "reply": reply,
        "approval": null,
        "waiting": null,
        "steps": [],
        "actions": [],
    })
}

#[tokio::test(flavor = "multi_thread")]
async fn a_no_wait_send_prints_its_targets_and_skips_the_run() {
    use neha::surface::CommandCall;

    let target_run = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::MessageSend(_) => Ok(serde_json::json!({
            "message": neha::id::Id::new(),
            "sender": neha::id::Id::new(),
            "targets": [{"kind": "queued", "bot": bot, "run": target_run, "position": 2}],
        })),
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = run(
        &home,
        &credential,
        &[
            "chat",
            "send",
            "--no-wait",
            "--chat",
            &chat.to_string(),
            "hello",
        ],
    );
    assert!(output.contains("queued (position 2)"), "{output}");
    assert!(output.contains(&format!("run {target_run}")), "{output}");
    assert!(output.contains(&format!("bot {bot}")), "{output}");
    let commands = commands.lock().unwrap();
    assert_eq!(
        commands.len(),
        1,
        "a no-wait send polls no Run: {commands:?}"
    );
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_send_replays_a_pre_receipt_result() {
    use neha::surface::CommandCall;

    let target_run = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::MessageSend(_) => {
            Ok(serde_json::json!({"run": target_run, "status": "succeeded"}))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat.to_string(), "hello"],
    );
    assert!(
        output.contains(&format!("run {target_run} (succeeded)")),
        "{output}"
    );
    let commands = commands.lock().unwrap();
    assert_eq!(
        commands.len(),
        1,
        "the legacy result is terminal: {commands:?}"
    );
    space.abort();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_malformed_receipt_is_refused() {
    use neha::surface::CommandCall;

    let payloads = [
        serde_json::json!({
            "message": neha::id::Id::new(),
            "sender": neha::id::Id::new(),
            "targets": [{"kind": "bogus"}],
        }),
        serde_json::json!({"run": neha::id::Id::new(), "status": 17}),
        serde_json::json!({"runs": [null], "status": "bogus"}),
        serde_json::json!({
            "message": neha::id::Id::new(),
            "sender": neha::id::Id::new(),
        }),
    ];
    for payload in payloads {
        let (url, _commands, space) = fake_space({
            let payload = payload.clone();
            move |command| match command {
                CommandCall::MessageSend(_) => Ok(payload.clone()),
                other => Err((
                    neha::error::ErrorCode::InvalidArgument,
                    format!("the fake Space did not expect {other:?}"),
                )),
            }
        });
        let directory = tempfile::tempdir().unwrap();
        let home = directory.path().join("home");
        let credential = fake_credential(directory.path(), &url);
        let output = cli(
            &home,
            &credential,
            &[
                "chat",
                "send",
                "--chat",
                &neha::id::Id::new().to_string(),
                "hello",
            ],
        );
        assert!(
            !output.status.success(),
            "a malformed result must fail ({payload}): {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            stderr.contains("Message result") || stderr.contains("legacy"),
            "{payload}: {stderr}"
        );
        space.abort();
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn a_chat_send_follows_every_resumed_target() {
    use neha::surface::CommandCall;

    let first = neha::id::Id::new();
    let second = neha::id::Id::new();
    let first_reply = neha::id::Id::new();
    let second_reply = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::MessageSend(_) => Ok(serde_json::json!({
            "message": neha::id::Id::new(),
            "sender": neha::id::Id::new(),
            "targets": [
                {"kind": "answered", "bot": bot, "run": first, "question": neha::id::Id::new()},
                {"kind": "answered", "bot": bot, "run": second, "question": neha::id::Id::new()},
            ],
        })),
        CommandCall::RunShow { run } => {
            let reply = if run == first {
                first_reply
            } else if run == second {
                second_reply
            } else {
                return Err((
                    neha::error::ErrorCode::InvalidArgument,
                    "the fake Space follows an unknown Run".to_owned(),
                ));
            };
            Ok(serde_json::json!({
                "id": run,
                "status": "succeeded",
                "reply": reply,
                "approval": null,
                "waiting": null,
                "steps": [],
                "actions": [],
            }))
        }
        CommandCall::ChatRead { .. } | CommandCall::ConversationRead { .. } => {
            Ok(serde_json::json!([{
                "id": first_reply,
                "text": "first done",
            }, {
                "id": second_reply,
                "text": "second done",
            }]))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = run(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat.to_string(), "answer"],
    );
    assert!(output.contains("first done"), "{output}");
    assert!(output.contains("second done"), "{output}");
    let commands = commands.lock().unwrap();
    let followed = commands
        .iter()
        .filter_map(|command| match command {
            CommandCall::RunShow { run } => Some(*run),
            _ => None,
        })
        .collect::<std::collections::HashSet<_>>();
    assert_eq!(
        followed,
        [first, second].into_iter().collect(),
        "both resumed targets are followed: {commands:?}"
    );
    space.abort();
}

// A terminal answers a Bot's takeover request: the Card's sentence, then
// `n`, which the CLI sends as a declined decision, and the run continues.
#[tokio::test(flavor = "multi_thread")]
async fn a_takeover_request_is_answered_not_now_on_a_terminal() {
    use neha::surface::CommandCall;
    use std::sync::atomic::{AtomicBool, Ordering};

    if !tty_available() {
        eprintln!("skipping the takeover terminal test: script(1) is not available");
        return;
    }
    let run = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let reply = neha::id::Id::new();
    let request = neha::id::Id::new();
    let answered = Arc::new(AtomicBool::new(false));
    let (url, commands, space) = fake_space({
        let answered = Arc::clone(&answered);
        move |command| match command {
            CommandCall::MessageSend(_) => Ok(serde_json::json!({
                "message": neha::id::Id::new(),
                "sender": neha::id::Id::new(),
                "targets": [{"kind": "steered", "bot": bot, "run": run}],
            })),
            CommandCall::RunShow { .. } => {
                if answered.load(Ordering::SeqCst) {
                    Ok(finished_run_view(run, reply))
                } else {
                    Ok(waiting_run_view(
                        run,
                        bot,
                        serde_json::json!({
                            "reason": "takeover",
                            "text": "Sign in to the bank, then tell me.",
                            "request": request,
                        }),
                    ))
                }
            }
            CommandCall::TakeoverDecide {
                run: asked,
                request: answered_request,
                take_control,
            } => {
                assert_eq!(asked, run);
                assert_eq!(answered_request, request);
                assert!(!take_control, "the terminal only answers Not now");
                answered.store(true, Ordering::SeqCst);
                Ok(serde_json::json!({"run": run, "status": "declined"}))
            }
            CommandCall::ChatRead { .. } => Ok(serde_json::json!([{
                "id": reply,
                "text": "The Bot signed in another way.",
            }])),
            other => Err((
                neha::error::ErrorCode::InvalidArgument,
                format!("the fake Space did not expect {other:?}"),
            )),
        }
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let mut tty = TtyCli::spawn(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat.to_string(), "sign in"],
    );

    let sentence = tty.expect_containing("Sign in to the bank");
    assert!(
        sentence.contains("The Bot asks you to take control:"),
        "{sentence}"
    );
    tty.answer("n");
    let (ok, output) = tty.finish();
    assert!(ok, "the answered send must finish:\n{output}");
    assert!(
        output.contains("Take control in the web app, or type `n` for Not now:"),
        "{output}"
    );
    assert!(
        output.contains("The Bot signed in another way."),
        "{output}"
    );
    assert!(output.contains("(succeeded)"), "{output}");
    let commands = commands.lock().unwrap();
    assert!(
        commands.iter().any(|command| matches!(
            command,
            CommandCall::TakeoverDecide {
                take_control: false,
                ..
            }
        )),
        "the terminal sends a declined takeover: {commands:?}"
    );
    assert!(
        !commands.iter().any(|command| matches!(
            command,
            CommandCall::TakeoverDecide {
                take_control: true,
                ..
            }
        )),
        "the terminal never takes control: {commands:?}"
    );
    space.abort();
}

// A run waiting for a User to give its screen back keeps following: the
// terminal says so and prints the reply when the run ends.
#[tokio::test(flavor = "multi_thread")]
async fn a_run_waiting_for_control_keeps_following() {
    use neha::surface::CommandCall;
    use std::sync::atomic::{AtomicUsize, Ordering};

    let run = neha::id::Id::new();
    let bot = neha::id::Id::new();
    let chat = neha::id::Id::new();
    let reply = neha::id::Id::new();
    let polls = Arc::new(AtomicUsize::new(0));
    let (url, commands, space) = fake_space({
        let polls = Arc::clone(&polls);
        move |command| match command {
            CommandCall::MessageSend(_) => Ok(serde_json::json!({
                "message": neha::id::Id::new(),
                "sender": neha::id::Id::new(),
                "targets": [{"kind": "steered", "bot": bot, "run": run}],
            })),
            CommandCall::RunShow { .. } => {
                if polls.fetch_add(1, Ordering::SeqCst) == 0 {
                    Ok(waiting_run_view(
                        run,
                        bot,
                        serde_json::json!({"reason": "control"}),
                    ))
                } else {
                    Ok(finished_run_view(run, reply))
                }
            }
            CommandCall::ChatRead { .. } => Ok(serde_json::json!([{
                "id": reply,
                "text": "The Bot continued after the User finished.",
            }])),
            other => Err((
                neha::error::ErrorCode::InvalidArgument,
                format!("the fake Space did not expect {other:?}"),
            )),
        }
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = cli(
        &home,
        &credential,
        &["chat", "send", "--chat", &chat.to_string(), "look again"],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "a wait for control is no failure:\nstdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        stdout.contains("The User is using the Bot's screen"),
        "{stdout}"
    );
    // A terminal that cannot answer the wait still tells the User how to end
    // it from another one, naming the Bot whose screen it is.
    assert!(
        stdout.contains(&format!("neha computer control release {bot}")),
        "{stdout}"
    );
    assert!(
        stdout.contains("The Bot continued after the User finished."),
        "{stdout}"
    );
    let commands = commands.lock().unwrap();
    assert!(
        !commands
            .iter()
            .any(|command| matches!(command, CommandCall::ApprovalDecide { .. })),
        "a wait for control asks no approval: {commands:?}"
    );
    space.abort();
}

// `neha computer control release` sends one command and prints its answer.
#[tokio::test(flavor = "multi_thread")]
async fn computer_control_release_prints_the_space_answer() {
    use neha::surface::CommandCall;

    let bot = neha::id::Id::new();
    let (url, commands, space) = fake_space(move |command| match command {
        CommandCall::ControlRelease { bot: asked } => {
            Ok(serde_json::json!({"bot": asked, "action": "released"}))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = cli(
        &home,
        &credential,
        &["computer", "control", "release", &bot.to_string()],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(stdout.trim(), format!("Released the screen of Bot {bot}."));
    let commands = commands.lock().unwrap();
    assert_eq!(
        commands.as_slice(),
        [CommandCall::ControlRelease { bot }],
        "the command names the Bot whose screen is released"
    );
    space.abort();
}

// A release the Space answers with a withdrawal says the request was
// withdrawn, not that a screen was given back.
#[tokio::test(flavor = "multi_thread")]
async fn computer_control_release_prints_a_withdrawn_takeover() {
    use neha::surface::CommandCall;

    let bot = neha::id::Id::new();
    let (url, _commands, space) = fake_space(move |command| match command {
        CommandCall::ControlRelease { bot: asked } => {
            Ok(serde_json::json!({"bot": asked, "action": "withdrawn", "session": null}))
        }
        other => Err((
            neha::error::ErrorCode::InvalidArgument,
            format!("the fake Space did not expect {other:?}"),
        )),
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = cli(
        &home,
        &credential,
        &["computer", "control", "release", &bot.to_string()],
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        output.status.success(),
        "stdout: {stdout}\nstderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert_eq!(
        stdout.trim(),
        format!("Withdrew the takeover request for Bot {bot}.")
    );
    space.abort();
}

// A Space that controls no screen for the Bot refuses the release, and the
// terminal prints the refusal.
#[tokio::test(flavor = "multi_thread")]
async fn computer_control_release_prints_the_refusal() {
    let bot = neha::id::Id::new();
    let (url, _commands, space) = fake_space(|_| {
        Err((
            neha::error::ErrorCode::Conflict,
            "you are not controlling this screen".to_owned(),
        ))
    });
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = fake_credential(directory.path(), &url);
    let output = cli(
        &home,
        &credential,
        &["computer", "control", "release", &bot.to_string()],
    );
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(!output.status.success(), "stderr: {stderr}");
    assert!(
        stderr.contains("you are not controlling this screen"),
        "{stderr}"
    );
    space.abort();
}
