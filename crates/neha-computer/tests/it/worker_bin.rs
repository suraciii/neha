//! The Worker binary: the multicall entry point and a Bot's three CLI commands.
//!
//! The test runs the real `neha-worker` executable against a local HTTP server
//! that records what the Bot's shell sends. It covers the three commands
//! `specs/cli/product.md` promises a Hosted Worker's Bot — `file get`,
//! `chat send --file`, and `page save` — and the worker daemon entry, which
//! must ask for the container's environment before it connects anywhere.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use neha::id::Id;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

/// The binary Cargo built for the integration test.
const BIN: &str = env!("CARGO_BIN_EXE_neha-worker");

/// One request the stub Space received.
#[derive(Clone, Debug)]
struct Request {
    method: String,
    path: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

/// A stub Space for the `/api/bot/*` endpoints the Worker's Bot CLI uses.
struct StubSpace {
    url: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl StubSpace {
    /// Starts the stub on a loopback port and records every request.
    async fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let recorded = Arc::clone(&recorded);
                tokio::spawn(async move {
                    let request = read_request(&mut socket).await;
                    let response = answer(&request);
                    recorded.lock().unwrap().push(request);
                    let _ = socket.write_all(&response).await;
                    let _ = socket.shutdown().await;
                });
            }
        });

        Self { url, requests }
    }

    /// Returns every request received so far.
    fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }
}

/// Reads one HTTP/1.1 request.
async fn read_request(socket: &mut tokio::net::TcpStream) -> Request {
    let mut raw = Vec::new();
    let header_end = loop {
        let mut chunk = [0_u8; 4096];
        let read = socket.read(&mut chunk).await.unwrap_or(0);
        assert!(read > 0, "the stub Space read no request");
        raw.extend_from_slice(&chunk[..read]);
        if let Some(end) = find_header_end(&raw) {
            break end;
        }
    };
    let head = String::from_utf8(raw[..header_end].to_vec()).unwrap();
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next().unwrap().split_whitespace();
    let method = request_line.next().unwrap().to_owned();
    let path = request_line.next().unwrap().to_owned();
    let mut headers = HashMap::new();
    for line in lines {
        if let Some((name, value)) = line.split_once(':') {
            headers.insert(name.trim().to_ascii_lowercase(), value.trim().to_owned());
        }
    }
    let length = headers
        .get("content-length")
        .and_then(|value| value.parse::<usize>().ok())
        .unwrap_or(0);
    let body_start = header_end + 4;
    while raw.len() < body_start + length {
        let mut chunk = [0_u8; 4096];
        let read = socket.read(&mut chunk).await.unwrap_or(0);
        assert!(read > 0, "the stub Space read a short body");
        raw.extend_from_slice(&chunk[..read]);
    }
    let body = raw[body_start..body_start + length].to_vec();

    Request {
        method,
        path,
        headers,
        body,
    }
}

/// Returns the offset of the blank line that ends the headers.
fn find_header_end(raw: &[u8]) -> Option<usize> {
    raw.windows(4).position(|window| window == b"\r\n\r\n")
}

/// Answers one request the way a Space would.
fn answer(request: &Request) -> Vec<u8> {
    let (content_type, body) =
        if request.path.starts_with("/api/bot/files/") && request.method == "GET" {
            (
                "application/octet-stream",
                "the file's bytes".as_bytes().to_vec(),
            )
        } else if request.path.starts_with("/api/bot/files") {
            ("application/json", file_summary().to_string().into_bytes())
        } else if request.path.starts_with("/api/bot/messages") {
            (
                "application/json",
                json!({"message": Id::new()}).to_string().into_bytes(),
            )
        } else if request.path.starts_with("/api/bot/pages") {
            (
                "application/json",
                json!({"page": Id::new(), "version": 2, "message": Id::new()})
                    .to_string()
                    .into_bytes(),
            )
        } else {
            (
                "application/json",
                json!({"code": "not_found", "message": "no such endpoint"})
                    .to_string()
                    .into_bytes(),
            )
        };
    let mut response = format!(
        "HTTP/1.1 200 OK\r\ncontent-type: {content_type}\r\ncontent-length: {}\r\nconnection: close\r\n",
        body.len()
    )
    .into_bytes();
    if request.path.starts_with("/api/bot/files/") && request.method == "GET" {
        response
            .extend_from_slice(b"content-disposition: attachment; filename*=UTF-8''hello.txt\r\n");
    }
    response.extend_from_slice(b"\r\n");
    response.extend_from_slice(&body);

    response
}

/// The Space's answer to a Bot File upload.
fn file_summary() -> Value {
    json!({
        "id": Id::new(),
        "chat": Id::new(),
        "name": "notes.txt",
        "media_type": "text/plain",
        "size": 5,
        "sha256": "00",
        "author": {"kind": "bot", "bot": Id::new()},
        "at": "2026-01-01T00:00:00Z",
        "seq": 1,
    })
}

/// Runs the Worker binary with a clean environment plus one Bot shell's.
async fn run_bot_command(
    home: &Path,
    space_url: &str,
    chat: Id,
    arguments: &[&str],
) -> std::process::Output {
    let mut command = tokio::process::Command::new(BIN);
    command
        .env_clear()
        .env("HOME", home)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("NEHA_BOT_TOKEN", "run-token")
        .env("NEHA_SPACE_URL", space_url)
        .env("NEHA_CHAT", chat.to_string())
        .args(arguments)
        .kill_on_drop(true);
    tokio::time::timeout(std::time::Duration::from_secs(20), command.output())
        .await
        .expect("the Worker binary did not answer")
        .expect("the Worker binary did not start")
}

/// Writes one file the Bot sends.
fn bot_file(directory: &Path, name: &str, body: &str) -> std::path::PathBuf {
    let path = directory.join(name);
    std::fs::write(&path, body).unwrap();
    path
}

fn stdout(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stdout).into_owned()
}

fn stderr(output: &std::process::Output) -> String {
    String::from_utf8_lossy(&output.stderr).into_owned()
}

#[tokio::test]
async fn the_worker_binary_runs_a_bots_three_file_and_page_commands() {
    let stub = StubSpace::start().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = home.path().join("bot-folder");
    std::fs::create_dir_all(&workspace).unwrap();
    let chat = Id::new();

    // `neha file get <id>` writes the File into the Bot's directory.
    let file = Id::new();
    let output = run_bot_command(
        &workspace,
        &stub.url,
        chat,
        &["file", "get", &file.to_string()],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        std::fs::read_to_string(workspace.join("hello.txt")).unwrap(),
        "the file's bytes"
    );
    assert!(stdout(&output).contains("hello.txt"));
    assert!(stdout(&output).contains("  file "));
    assert!(stdout(&output).contains("(hello.txt)"));
    let requests = stub.requests();
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, format!("/api/bot/files/{file}"));
    assert_eq!(
        requests[0].headers.get("authorization").map(String::as_str),
        Some("Bearer run-token")
    );

    // `neha chat send --file <path>` uploads the File, then posts the Message.
    let notes = bot_file(&workspace, "notes.txt", "hello");
    let output = run_bot_command(
        &workspace,
        &stub.url,
        chat,
        &[
            "chat",
            "send",
            "--file",
            &notes.to_string_lossy(),
            "read this",
        ],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains(&format!("Chat {chat}")));
    assert!(stdout(&output).contains("  file "));
    assert!(stdout(&output).contains("(notes.txt)"));
    let requests = stub.requests();
    let upload = requests
        .iter()
        .find(|request| request.path.starts_with("/api/bot/files?"))
        .expect("the Message's File upload");
    assert_eq!(upload.method, "POST");
    assert_eq!(upload.body, b"hello");
    assert!(upload.path.contains("name=notes.txt"), "{}", upload.path);
    let message = requests
        .iter()
        .find(|request| request.path.starts_with("/api/bot/messages"))
        .expect("the Message");
    let body: Value = serde_json::from_slice(&message.body).unwrap();
    assert_eq!(body["chat"], json!(chat));
    assert_eq!(body["text"], json!("read this"));
    assert!(body["file"].is_string());

    // `neha page save --file <path> --title <title>` creates a Page.
    let page = bot_file(&workspace, "report.html", "<html>report</html>");
    let output = run_bot_command(
        &workspace,
        &stub.url,
        chat,
        &[
            "page",
            "save",
            "--file",
            &page.to_string_lossy(),
            "--title",
            "Report",
        ],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("Saved Page"));
    let requests = stub.requests();
    let save = requests
        .iter()
        .find(|request| request.path.starts_with("/api/bot/pages"))
        .expect("the Page save");
    assert_eq!(save.method, "POST");
    assert_eq!(save.body, b"<html>report</html>");
    assert!(save.path.contains("title=Report"), "{}", save.path);
    assert!(save.path.contains("command="), "{}", save.path);

    // `--page <id>` appends a version and sends no title.
    let existing = Id::new();
    let output = run_bot_command(
        &workspace,
        &stub.url,
        chat,
        &[
            "page",
            "save",
            "--file",
            &page.to_string_lossy(),
            "--page",
            &existing.to_string(),
        ],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    let requests = stub.requests();
    let update = requests
        .iter()
        .find(|request| {
            request
                .path
                .starts_with(&format!("/api/bot/pages/{existing}"))
        })
        .expect("the Page update");
    assert!(!update.path.contains("title="), "{}", update.path);
}

#[tokio::test]
async fn every_worker_command_has_its_own_help_without_starting_the_daemon() {
    for arguments in [
        &["--help"][..],
        &["file", "--help"][..],
        &["file", "get", "--help"][..],
        &["chat", "send", "--help"][..],
        &["page", "--help"][..],
        &["page", "save", "--help"][..],
    ] {
        let mut command = tokio::process::Command::new(BIN);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .args(arguments)
            .kill_on_drop(true);
        let output = tokio::time::timeout(std::time::Duration::from_secs(20), command.output())
            .await
            .expect("the Worker binary did not answer")
            .expect("the Worker binary did not start");
        assert!(
            output.status.success(),
            "{arguments:?}: {}",
            stderr(&output)
        );
        assert!(!stdout(&output).contains("starting"), "{arguments:?}");
    }
}

#[tokio::test]
async fn the_worker_binary_defaults_to_the_daemon_and_needs_its_container_environment() {
    // The image's ENTRYPOINT names no command, so the bare invocation and the
    // two documented spellings all enter the worker daemon. With no container
    // environment it refuses before connecting anywhere, naming the variable
    // the Supervisor must inject.
    for arguments in [&[][..], &["worker"][..], &["computer", "worker"][..]] {
        let mut command = tokio::process::Command::new(BIN);
        command
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .args(arguments)
            .kill_on_drop(true);
        let output = tokio::time::timeout(std::time::Duration::from_secs(20), command.output())
            .await
            .expect("the worker daemon did not refuse in time")
            .expect("the worker daemon did not start");
        assert!(!output.status.success(), "{arguments:?} started");
        assert!(
            stderr(&output).contains("NEHA_WORKER_SPACE_URL"),
            "{arguments:?}: {}",
            stderr(&output)
        );
    }

    // A malformed Space URL is refused as unusable, still before connecting.
    let mut command = tokio::process::Command::new(BIN);
    command
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("NEHA_WORKER_SPACE_URL", "not-a-url")
        .env("NEHA_WORKER_COMPUTER", Id::new().to_string())
        .env("NEHA_WORKER_TOKEN", "worker-token")
        .arg("worker")
        .kill_on_drop(true);
    let output = tokio::time::timeout(std::time::Duration::from_secs(20), command.output())
        .await
        .expect("the worker daemon did not refuse in time")
        .expect("the worker daemon did not start");
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("NEHA_WORKER_SPACE_URL is not usable"),
        "{}",
        stderr(&output)
    );
}
