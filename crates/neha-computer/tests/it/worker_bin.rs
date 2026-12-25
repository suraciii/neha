//! The Worker binary: the multicall entry point and a Bot's CLI commands.
//!
//! The test runs the real `neha-worker` executable against a local HTTP server
//! that records what the Bot's shell sends. It covers the commands a
//! Hosted Worker's scoped Bot shell provides — `library list`, `file get`, `file put`,
//! `chat send --file`, `page get`, `page save`, `board read`, `task list`,
//! `task get`, `thread read`, and `guide` (see `specs/client/cli.md`) — and the worker
//! daemon entry, which must ask for the container's
//! environment before it connects anywhere.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

use neha::id::Id;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

/// The binary Cargo built for the integration test.
const BIN: &str = env!("CARGO_BIN_EXE_neha-worker");

/// The File the stub Space records for one upload.
const STUB_FILE_ID: &str = "0190a5d0-0000-7000-8000-000000000001";
/// The Chat the stub Space names on a File summary.
const STUB_CHAT_ID: &str = "0190a5d0-0000-7000-8000-000000000002";
/// The Bot the stub Space records as the upload's author.
const STUB_BOT_ID: &str = "0190a5d0-0000-7000-8000-000000000003";
/// The Task the stub Space lists and reads.
const STUB_TASK_ID: &str = "0190a5d0-0000-7000-8000-000000000004";
/// The Thread the stub Space reads.
const STUB_THREAD_ID: &str = "0190a5d0-0000-7000-8000-000000000005";
/// A Thread whose answer left out older Messages by count.
const STUB_COUNT_TRUNCATED_THREAD_ID: &str = "0190a5d0-0000-7000-8000-000000000006";
/// A Thread whose answer was cut by the byte bound.
const STUB_BYTE_TRUNCATED_THREAD_ID: &str = "0190a5d0-0000-7000-8000-000000000007";
/// A Task whose Thread tail was cut by the byte bound.
const STUB_BYTE_TRUNCATED_TASK_ID: &str = "0190a5d0-0000-7000-8000-000000000008";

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
    let (content_type, body) = if request.path.starts_with("/api/bot/files/")
        && request.method == "GET"
    {
        (
            "application/octet-stream",
            "the file's bytes".as_bytes().to_vec(),
        )
    } else if request.path.starts_with("/api/bot/files") {
        (
            "application/json",
            uploaded_file_summary(&request.path, request.body.len())
                .to_string()
                .into_bytes(),
        )
    } else if request.path.starts_with("/api/bot/library") && request.method == "GET" {
        (
            "application/json",
            json!({
                "pages": [{
                    "id": STUB_FILE_ID,
                    "bot": STUB_BOT_ID,
                    "chat": STUB_CHAT_ID,
                    "owner": STUB_BOT_ID,
                    "title": "Design Review",
                    "current_version": 2,
                    "access": "private",
                    "shared": false,
                    "created": "2026-01-01T00:00:00Z",
                    "updated": "2026-01-01T00:00:00Z",
                }],
                "files": [file_summary()],
            })
            .to_string()
            .into_bytes(),
        )
    } else if request.path.starts_with("/api/bot/board") && request.method == "GET" {
        ("application/json", board_read().to_string().into_bytes())
    } else if request.path.starts_with("/api/bot/tasks/") && request.method == "GET" {
        (
            "application/json",
            task_read(&request.path).to_string().into_bytes(),
        )
    } else if request.path.starts_with("/api/bot/tasks") && request.method == "GET" {
        ("application/json", task_list().to_string().into_bytes())
    } else if request.path.starts_with("/api/bot/threads/") && request.method == "GET" {
        (
            "application/json",
            thread_read(&request.path).to_string().into_bytes(),
        )
    } else if request.path.starts_with("/api/bot/pages/") && request.method == "GET" {
        (
            "text/html; charset=utf-8",
            b"<h1>Design Review</h1>".to_vec(),
        )
    } else if request.path == "/api/bot/export" && request.method == "GET" {
        (
            "text/markdown; charset=utf-8",
            b"# Scout\n\n---\n\n### Owner\n\nHello from Bot export.\n".to_vec(),
        )
    } else if request.path.starts_with("/api/bot/audio/transcribe") && request.method == "POST" {
        let payload = if request.path.contains("timestamps=1") {
            json!({
                "raw_text": "Part one. Listen carefully.",
                "text": "Part one. Listen carefully.",
                "model": "whisper-1",
                "provider": "Space Voice",
                "language": "en",
                "duration_ms": 2500,
                "segments": [
                    {"start_ms": 0, "end_ms": 1100, "text": "Part one."},
                    {"start_ms": 1100, "end_ms": 2500, "text": "Listen carefully."}
                ]
            })
        } else {
            json!({
                "raw_text": "Part one. Listen carefully.",
                "text": "Part one. Listen carefully.",
                "model": "whisper-1",
                "provider": "Space Voice"
            })
        };
        ("application/json", payload.to_string().into_bytes())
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
///
/// The shape is the full `neha::surface::FileSummary` the full CLI parses,
/// including `Author`'s `{kind, id}` tag, so the Worker cannot pass with a
/// File the real client would refuse.
fn file_summary() -> Value {
    json!({
        "id": STUB_FILE_ID,
        "chat": STUB_CHAT_ID,
        "name": "notes.txt",
        "media_type": "text/plain",
        "size": 5,
        "sha256": "00",
        "author": {"kind": "bot", "id": STUB_BOT_ID},
        "at": "2026-01-01T00:00:00Z",
        "seq": "1",
    })
}

/// The Space's answer to a Bot File upload: the File it recorded under the
/// name and media type the Bot sent, as large as the bytes it received.
fn uploaded_file_summary(path: &str, size: usize) -> Value {
    let mut summary = file_summary();
    if let Some(name) = query_value(path, "name") {
        summary["name"] = json!(name);
    }
    if let Some(media_type) = query_value(path, "media_type") {
        summary["media_type"] = json!(percent_decoded(media_type));
    }
    summary["size"] = json!(size);
    summary
}

/// Decodes the percent-escapes a query value carries, such as the `/` of a
/// media type.
fn percent_decoded(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        let hex = bytes.get(index + 1..index + 3);
        if bytes[index] == b'%'
            && let Some(high) = hex.and_then(|hex| (hex[0] as char).to_digit(16))
            && let Some(low) = hex.and_then(|hex| (hex[1] as char).to_digit(16))
        {
            decoded.push(u8::try_from(high * 16 + low).unwrap());
            index += 3;
        } else {
            decoded.push(bytes[index]);
            index += 1;
        }
    }
    String::from_utf8(decoded).unwrap()
}

/// The Board answer the stub Space returns for `board read`.
fn board_read() -> Value {
    json!({
        "container": "board",
        "id": STUB_CHAT_ID,
        "name": "Launch",
        "description": "Release coordination",
        "owner": STUB_BOT_ID,
        "archived": false,
        "canvas": {
            "revision": 2,
            "content": "# Launch\nship it",
            "updated_at": "2026-01-01T00:00:00Z",
        },
        "library": {"pages": [], "files": [file_summary()]},
    })
}

/// One Task as the stub Space's pull endpoints return it.
fn stub_task() -> Value {
    json!({
        "task": STUB_TASK_ID,
        "group": STUB_CHAT_ID,
        "thread": STUB_THREAD_ID,
        "owner": STUB_BOT_ID,
        "state": "ready",
        "assignee": STUB_BOT_ID,
        "claimed_by": null,
        "tags": ["ops"],
        "needs": [],
        "created": "2026-01-01T00:00:00Z",
    })
}

/// One Thread Message as the stub Space's pull endpoints return it.
fn stub_message(text: &str, seq: &str) -> Value {
    json!({
        "id": STUB_THREAD_ID,
        "chat": STUB_CHAT_ID,
        "author": {"kind": "bot", "id": STUB_BOT_ID},
        "acting": null,
        "text": text,
        "file": null,
        "at": "2026-01-01T00:00:00Z",
        "seq": seq,
        "run": null,
        "runs": [],
        "mentions": [],
        "all_bots": false,
    })
}

/// The answer to `task list`.
fn task_list() -> Value {
    json!({"tasks": [stub_task()], "total": 1})
}

/// The answer to `task get`.
fn task_read(path: &str) -> Value {
    if path.contains(STUB_BYTE_TRUNCATED_TASK_ID) {
        // The byte bound kept fewer Messages than the requested tail.
        return json!({
            "task": stub_task(),
            "messages": [stub_message("m0", "1"), stub_message("m1", "2")],
            "truncated": true,
        });
    }
    json!({"task": stub_task(), "messages": [stub_message("the task root", "7")]})
}

/// The answer to `thread read`.
fn thread_read(path: &str) -> Value {
    let tail = query_value(path, "tail")
        .and_then(|tail| tail.parse::<usize>().ok())
        .unwrap_or(20);
    if path.contains(STUB_COUNT_TRUNCATED_THREAD_ID) {
        // A count-truncated answer holds exactly the requested tail.
        let messages = (0..tail).map(stub_message_at).collect::<Vec<_>>();
        return json!({"thread": STUB_COUNT_TRUNCATED_THREAD_ID, "messages": messages, "truncated": true});
    }
    if path.contains(STUB_BYTE_TRUNCATED_THREAD_ID) {
        // The byte bound kept fewer Messages than the requested tail.
        return json!({
            "thread": STUB_BYTE_TRUNCATED_THREAD_ID,
            "messages": [stub_message("m0", "1"), stub_message("m1", "2")],
            "truncated": true,
        });
    }
    json!({"thread": STUB_THREAD_ID, "messages": [stub_message("the task root", "7")]})
}

/// One short Message for the index-th row of a generated tail.
fn stub_message_at(index: usize) -> Value {
    stub_message(&format!("m{index}"), &format!("{}", index + 1))
}

/// Reads one query value from a request path.
fn query_value<'a>(path: &'a str, name: &str) -> Option<&'a str> {
    path.split_once('?')?
        .1
        .split('&')
        .find_map(|pair| match pair.split_once('=') {
            Some((key, value)) if key == name => Some(value),
            _ => None,
        })
}

/// Clears the Worker's environment while keeping the operating system's.
///
/// On Windows a cleared environment also drops `SystemRoot`; Winsock then
/// fails with `WSAEPROVIDERFAILEDINIT` (10106) before the Worker can reach the
/// stub Space. The clean-environment contract is about application settings,
/// not the OS plumbing the loader and Winsock need.
fn clean_environment(command: &mut tokio::process::Command) {
    command.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    #[cfg(windows)]
    for name in ["SystemRoot", "windir", "SystemDrive", "TEMP", "TMP"] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
}

/// Runs the Worker binary with a clean environment plus one Bot shell's.
async fn run_bot_command(
    home: &Path,
    space_url: &str,
    chat: Id,
    arguments: &[&str],
) -> std::process::Output {
    let mut command = tokio::process::Command::new(BIN);
    clean_environment(&mut command);
    command
        .env("HOME", home)
        .env("NEHA_BOT_TOKEN", "run-token")
        .env("NEHA_SPACE_URL", space_url)
        .env("NEHA_CHAT", chat.to_string())
        .args(arguments);
    output_of(command).await
}

/// Runs one Worker-binary spelling with a clean environment.
async fn run_binary(binary: &Path, arguments: &[&str]) -> std::process::Output {
    let mut command = tokio::process::Command::new(binary);
    clean_environment(&mut command);
    command.args(arguments);
    output_of(command).await
}

/// Runs one prepared command, bounded so a started daemon cannot hang a test.
async fn output_of(mut command: tokio::process::Command) -> std::process::Output {
    command.kill_on_drop(true);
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
    assert!(stdout(&output).contains("Wrote"));
    assert!(stdout(&output).contains("hello.txt"));
    let requests = stub.requests();
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, format!("/api/bot/files/{file}"));
    assert_eq!(
        requests[0].headers.get("authorization").map(String::as_str),
        Some("Bearer run-token")
    );

    // `--out -` streams the File bytes to stdout without creating a `-` file.
    let output = run_bot_command(
        &workspace,
        &stub.url,
        chat,
        &["file", "get", &file.to_string(), "--out", "-"],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output), "the file's bytes");
    assert!(
        !workspace.join("-").exists(),
        "`file get --out -` must write to stdout, not create a literal `-` file"
    );

    // `--out=` writes the Space's bytes to the local path, and the result is
    // still only the full CLI's `Wrote ... (N bytes).` line.
    let renamed = workspace.join("renamed.md");
    let output = run_bot_command(
        &workspace,
        &stub.url,
        chat,
        &[
            "file",
            "get",
            &file.to_string(),
            &format!("--out={}", renamed.display()),
        ],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        std::fs::read_to_string(&renamed).unwrap(),
        "the file's bytes"
    );
    assert!(stdout(&output).contains("Wrote"));
    assert!(!stdout(&output).contains("  file "), "{}", stdout(&output));

    // `neha chat send --file <path>` uploads the File, then posts the Message.
    let notes = bot_file(&workspace, "notes.txt", "hello");
    let output = run_bot_command(
        &workspace,
        &stub.url,
        chat,
        &[
            "chat",
            "send",
            &format!("--file={}", notes.to_string_lossy()),
            &format!("--chat={chat}"),
            "read this",
        ],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains(&format!("Chat {chat}")));
    assert!(
        stdout(&output).contains(&format!("  file {STUB_FILE_ID} (notes.txt)")),
        "{}",
        stdout(&output)
    );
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
    assert_eq!(body["file"], json!(STUB_FILE_ID));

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

    // The one positional path is the same save, and the help names `--file`
    // as the recommended form.
    let output = run_bot_command(
        &workspace,
        &stub.url,
        chat,
        &["page", "save", &page.to_string_lossy(), "--title", "Report"],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("Saved Page"),
        "{}",
        stdout(&output)
    );
    let requests = stub.requests();
    let positional = requests
        .iter()
        .rfind(|request| request.path.starts_with("/api/bot/pages") && request.method == "POST")
        .expect("the positional Page save");
    assert_eq!(positional.body, b"<html>report</html>");
    assert!(
        positional.path.contains("title=Report"),
        "{}",
        positional.path
    );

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

    // `neha library list` and `--json` read `/api/bot/library`.
    let output = run_bot_command(&workspace, &stub.url, chat, &["library", "list"]).await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("Design Review"),
        "{}",
        stdout(&output)
    );
    assert!(stdout(&output).contains("notes.txt"), "{}", stdout(&output));

    let output = run_bot_command(&workspace, &stub.url, chat, &["library", "list", "--json"]).await;
    assert!(output.status.success(), "{}", stderr(&output));
    let listed: Value = serde_json::from_str(&stdout(&output)).expect("valid library JSON");
    assert_eq!(listed["pages"][0]["title"], json!("Design Review"));
    assert_eq!(listed["files"][0]["name"], json!("notes.txt"));

    // `neha page get <id>` writes `<id>.html` into `$HOME`, or writes to `--out`.
    let page_id = Id::new();
    let output = run_bot_command(
        &workspace,
        &stub.url,
        chat,
        &["page", "get", &page_id.to_string()],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("Wrote"), "{}", stdout(&output));
    assert_eq!(
        std::fs::read_to_string(workspace.join(format!("{page_id}.html"))).unwrap(),
        "<h1>Design Review</h1>"
    );

    let saved_page = workspace.join("review.html");
    let output = run_bot_command(
        &workspace,
        &stub.url,
        chat,
        &[
            "page",
            "get",
            &page_id.to_string(),
            "--out",
            &saved_page.to_string_lossy(),
        ],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        std::fs::read_to_string(&saved_page).unwrap(),
        "<h1>Design Review</h1>"
    );

    // `--out -` writes the Page bytes to stdout without creating a `-` file,
    // and `page download` is accepted as an alias matching `neha-app`.
    for verb in ["get", "download"] {
        let output = run_bot_command(
            &workspace,
            &stub.url,
            chat,
            &["page", verb, &page_id.to_string(), "--out", "-"],
        )
        .await;
        assert!(output.status.success(), "{}", stderr(&output));
        assert_eq!(stdout(&output), "<h1>Design Review</h1>");
        assert!(
            !workspace.join("-").exists(),
            "`--out -` must write to stdout, not create a literal `-` file"
        );
    }
}

#[tokio::test]
async fn the_worker_binary_pulls_a_bots_board_tasks_and_thread() {
    let stub = StubSpace::start().await;
    let home = tempfile::tempdir().unwrap();
    let chat = Id::new();

    // `neha board read` prints the Container, its Canvas, and the Library summary.
    let output = run_bot_command(home.path(), &stub.url, chat, &["board", "read"]).await;
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("Board") && text.contains("Launch"), "{text}");
    assert!(text.contains("Release coordination"), "{text}");
    assert!(text.contains("Canvas: revision 2"), "{text}");
    assert!(text.contains("# Launch\nship it"), "{text}");
    assert!(text.contains("notes.txt"), "{text}");
    let requests = stub.requests();
    let board = requests
        .iter()
        .find(|request| request.path.starts_with("/api/bot/board"))
        .expect("the Board read");
    assert_eq!(board.method, "GET");
    assert!(board.path.contains("include_canvas=true"), "{}", board.path);

    // `--no-canvas --json` leaves the body out and prints the same answer.
    let output = run_bot_command(
        home.path(),
        &stub.url,
        chat,
        &["board", "read", "--no-canvas", "--json"],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    let parsed: Value = serde_json::from_str(&stdout(&output)).expect("valid Board JSON");
    assert_eq!(parsed["name"], json!("Launch"));
    let requests = stub.requests();
    let last = requests.last().expect("the second Board read");
    assert!(last.path.contains("include_canvas=false"), "{}", last.path);

    // `task list` and `task get` read the Container's Tasks and their Thread tail.
    let output = run_bot_command(home.path(), &stub.url, chat, &["task", "list"]).await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains(STUB_TASK_ID),
        "{}",
        stdout(&output)
    );
    assert!(stdout(&output).contains("ready"), "{}", stdout(&output));

    let output = run_bot_command(
        home.path(),
        &stub.url,
        chat,
        &["task", "get", STUB_TASK_ID, "--tail", "3", "--json"],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    let parsed: Value = serde_json::from_str(&stdout(&output)).expect("valid Task JSON");
    assert_eq!(parsed["task"]["state"], json!("ready"));
    assert_eq!(parsed["messages"][0]["text"], json!("the task root"));
    let requests = stub.requests();
    let task = requests
        .iter()
        .find(|request| request.path.starts_with("/api/bot/tasks/"))
        .expect("the Task read");
    assert_eq!(task.path, format!("/api/bot/tasks/{STUB_TASK_ID}?tail=3"));

    // `thread read` prints the same Message lines without a JSON answer.
    let output = run_bot_command(
        home.path(),
        &stub.url,
        chat,
        &["thread", "read", STUB_THREAD_ID],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("[7] Bot: the task root"),
        "{}",
        stdout(&output)
    );

    // The `--before-seq` cursor reaches the Space as `before_seq`.
    let output = run_bot_command(
        home.path(),
        &stub.url,
        chat,
        &[
            "thread",
            "read",
            STUB_THREAD_ID,
            "--tail",
            "5",
            "--before-seq",
            "42",
        ],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    let requests = stub.requests();
    let paged = requests.last().expect("the paged Thread read");
    assert!(
        paged
            .path
            .starts_with(&format!("/api/bot/threads/{STUB_THREAD_ID}?")),
        "{}",
        paged.path
    );
    assert!(paged.path.contains("tail=5"), "{}", paged.path);
    assert!(paged.path.contains("before_seq=42"), "{}", paged.path);
}

#[tokio::test]
async fn the_worker_binary_prints_the_pull_truncation_notice() {
    let stub = StubSpace::start().await;
    let home = tempfile::tempdir().unwrap();
    let chat = Id::new();

    // A count-truncated answer holds the requested tail; raising --tail is a
    // valid way forward, and --before-seq pages further back.
    let output = run_bot_command(
        home.path(),
        &stub.url,
        chat,
        &["thread", "read", STUB_COUNT_TRUNCATED_THREAD_ID],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("older Messages omitted"), "{text}");
    assert!(text.contains("raise --tail"), "{text}");
    assert!(text.contains("--before-seq"), "{text}");

    // A byte-capped answer holds fewer Messages than the requested tail;
    // raising --tail cannot get past the bound, so the notice never says it.
    let output = run_bot_command(
        home.path(),
        &stub.url,
        chat,
        &["thread", "read", STUB_BYTE_TRUNCATED_THREAD_ID],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("byte bound"), "{text}");
    assert!(!text.contains("raise --tail"), "{text}");
    assert!(text.contains("--before-seq"), "{text}");

    // `task get` prints the same notice for its Thread tail.
    let output = run_bot_command(
        home.path(),
        &stub.url,
        chat,
        &["task", "get", STUB_BYTE_TRUNCATED_TASK_ID, "--tail", "5"],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    let text = stdout(&output);
    assert!(text.contains("byte bound"), "{text}");
    assert!(!text.contains("raise --tail"), "{text}");

    // The help names the recommended Page file form and the Thread cursor.
    let output = run_binary(Path::new(BIN), &["thread", "read", "--help"]).await;
    assert!(output.status.success(), "{}", stderr(&output));
    let help = stdout(&output);
    assert!(help.contains("--before-seq <seq>"), "{help}");
    let output = run_binary(Path::new(BIN), &["page", "save", "--help"]).await;
    assert!(output.status.success(), "{}", stderr(&output));
    let help = stdout(&output);
    assert!(help.contains("--file <path>"), "{help}");
    assert!(help.contains("positional"), "{help}");
}

#[tokio::test]
async fn a_double_dash_sends_help_as_literal_caption_text() {
    let stub = StubSpace::start().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = home.path().join("bot-folder");
    std::fs::create_dir_all(&workspace).unwrap();
    let notes = bot_file(&workspace, "source.txt", "hello");
    let chat = Id::new();

    let output = run_bot_command(
        &workspace,
        &stub.url,
        chat,
        &[
            "chat",
            "send",
            &format!("--file={}", notes.to_string_lossy()),
            "--",
            "--help",
        ],
    )
    .await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(stdout(&output).contains("Sent"), "{}", stdout(&output));
    assert!(!stdout(&output).contains("Usage"), "{}", stdout(&output));
    // The sent File's line names what the Space recorded — the bare file
    // name — never the local path.
    assert!(
        stdout(&output).contains(&format!("  file {STUB_FILE_ID} (source.txt)")),
        "{}",
        stdout(&output)
    );
    assert!(
        !stdout(&output).contains(&notes.parent().unwrap().display().to_string()),
        "{}",
        stdout(&output)
    );

    let requests = stub.requests();
    let message = requests
        .iter()
        .find(|request| request.path.starts_with("/api/bot/messages"))
        .expect("the caption Message");
    let body: Value = serde_json::from_slice(&message.body).unwrap();
    assert_eq!(body["text"], json!("--help"));
}

#[tokio::test]
async fn a_bot_uploads_a_file_with_file_put_and_sends_no_message() {
    let stub = StubSpace::start().await;
    let home = tempfile::tempdir().unwrap();
    let workspace = home.path().join("bot-folder");
    std::fs::create_dir_all(&workspace).unwrap();
    let chat = Id::new();
    const PNG_BYTES: &str = "png-bytes";
    let shot = bot_file(&workspace, "checkout.png", PNG_BYTES);
    let path = shot.to_string_lossy().into_owned();

    // The one line names the File a Card can reference, with the media type
    // its extension gave it and the size the Space received.
    let output = run_bot_command(&workspace, &stub.url, chat, &["file", "put", &path]).await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        format!(
            "Uploaded {STUB_FILE_ID} (checkout.png, image/png, {} bytes)\n",
            PNG_BYTES.len()
        )
    );
    // Only the upload reached the Space: no Message follows it.
    let requests = stub.requests();
    let [upload] = requests.as_slice() else {
        panic!("one request, not {requests:?}");
    };
    assert_eq!(upload.method, "POST");
    assert!(
        upload.path.starts_with("/api/bot/files?"),
        "{}",
        upload.path
    );
    assert_eq!(query_value(&upload.path, "name"), Some("checkout.png"));
    assert_eq!(query_value(&upload.path, "media_type"), Some("image%2Fpng"));
    assert_eq!(upload.body, PNG_BYTES.as_bytes());
    assert_eq!(
        upload.headers.get("authorization").map(String::as_str),
        Some("Bearer run-token")
    );

    // `--json` prints the File record alone, before or after the path.
    for arguments in [
        ["file", "put", "--json", path.as_str()],
        ["file", "put", path.as_str(), "--json"],
    ] {
        let output = run_bot_command(&workspace, &stub.url, chat, &arguments).await;
        assert!(
            output.status.success(),
            "{arguments:?}: {}",
            stderr(&output)
        );
        let text = stdout(&output);
        assert!(!text.contains("Uploaded"), "{arguments:?}: {text}");
        let record: Value = serde_json::from_str(&text).expect("valid File JSON");
        assert_eq!(record["id"], json!(STUB_FILE_ID));
        assert_eq!(record["name"], json!("checkout.png"));
        assert_eq!(record["media_type"], json!("image/png"));
        assert_eq!(record["size"], json!(PNG_BYTES.len()));
    }
    // Every request so far was an upload; none was a Message.
    let requests = stub.requests();
    assert_eq!(requests.len(), 3, "{requests:?}");
    assert!(
        requests.iter().all(|request| {
            request.method == "POST" && request.path.starts_with("/api/bot/files?")
        }),
        "{requests:?}"
    );

    // Outside a Bot's shell the command needs the token environment.
    let output = run_binary(Path::new(BIN), &["file", "put", &path]).await;
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("NEHA_BOT_TOKEN"),
        "{}",
        stderr(&output)
    );
    // A missing path, an unknown option, and a file that is not there are
    // refused before any request.
    let missing = workspace.join("missing.png");
    for (arguments, refusal) in [
        (vec!["file", "put"], "needs the path"),
        (
            vec!["file", "put", "--unknown", path.as_str()],
            "unknown option",
        ),
        (
            vec!["file", "put", "--json", "--json", path.as_str()],
            "more than once",
        ),
        (vec!["file", "put", "-"], "cannot read"),
        (
            vec!["file", "put", missing.to_string_lossy().as_ref()],
            "cannot read",
        ),
    ] {
        let output = run_bot_command(&workspace, &stub.url, chat, &arguments).await;
        assert!(!output.status.success(), "{arguments:?} was accepted");
        assert!(
            stderr(&output).contains(refusal),
            "{arguments:?}: {}",
            stderr(&output)
        );
    }
    assert_eq!(
        stub.requests().len(),
        3,
        "a refused command reached the Space"
    );

    // The `file` help lists the upload beside the download.
    let output = run_binary(Path::new(BIN), &["file", "--help"]).await;
    assert!(output.status.success(), "{}", stderr(&output));
    let help = stdout(&output);
    assert!(help.contains("neha file get <id>"), "{help}");
    assert!(help.contains("neha file put [--json] <path>"), "{help}");
}

#[tokio::test]
async fn every_worker_command_has_its_own_help_without_starting_the_daemon() {
    for arguments in [
        &["--help"][..],
        &["-h"][..],
        &["help"][..],
        &["worker", "--help"][..],
        &["worker", "-h"][..],
        &["worker", "help"][..],
        &["computer", "--help"][..],
        &["computer", "-h"][..],
        &["computer", "help"][..],
        &["computer", "worker", "--help"][..],
        &["computer", "worker", "help"][..],
        &["file", "--help"][..],
        &["file", "get", "--help"][..],
        &["file", "get", "-h"][..],
        &["file", "put", "--help"][..],
        &["file", "put", "-h"][..],
        &["audio", "--help"][..],
        &["audio", "transcribe", "--help"][..],
        &["audio", "transcribe", "-h"][..],
        &["chat", "--help"][..],
        &["chat", "send", "--help"][..],
        &["chat", "send", "-h"][..],
        &["chat", "export", "--help"][..],
        &["chat", "export", "-h"][..],
        &["page", "--help"][..],
        &["page", "get", "--help"][..],
        &["page", "get", "-h"][..],
        &["page", "save", "--help"][..],
        &["page", "save", "-h"][..],
        &["library", "--help"][..],
        &["library", "list", "--help"][..],
        &["library", "list", "-h"][..],
        &["board", "--help"][..],
        &["board", "read", "--help"][..],
        &["task", "--help"][..],
        &["task", "list", "--help"][..],
        &["task", "get", "-h"][..],
        &["thread", "--help"][..],
        &["thread", "read", "--help"][..],
        &["guide", "--help"][..],
        &["guide", "-h"][..],
        &["guide", "help"][..],
    ] {
        let output = run_binary(Path::new(BIN), arguments).await;
        assert!(
            output.status.success(),
            "{arguments:?}: {}",
            stderr(&output)
        );
        let text = stdout(&output);
        assert!(
            text.contains("neha") && !text.contains("Hosted Computer worker"),
            "{arguments:?} printed no usage: {text}"
        );
    }
}

#[tokio::test]
async fn the_worker_binary_prints_the_guides_without_a_container_environment() {
    // A Bot shell may read a guide before it has a token, and an SSH Computer
    // has no Space-facing environment at all: the bodies are compiled in, so a
    // clean environment still prints them and no request reaches a Space.
    let output = run_binary(Path::new(BIN), &["guide"]).await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        neha::guides::index_text(),
        "no argument prints the guide, its references, and the usage line"
    );

    let output = run_binary(Path::new(BIN), &["guide", "neha:doc"]).await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(
        stdout(&output),
        neha::guides::topic_text(neha::guides::GuideTopic::Guide(&neha::guides::DOC)),
        "neha:doc prints its index body and the full reference list"
    );

    for reference in neha::guides::DOC.references {
        let output = run_binary(Path::new(BIN), &["guide", reference.name]).await;
        assert!(output.status.success(), "{}", stderr(&output));
        let mut expected = reference.body.to_owned();
        if !expected.ends_with('\n') {
            expected.push('\n');
        }
        assert_eq!(stdout(&output), expected, "{}", reference.name);
    }

    // An unknown name is refused with the guide and every reference name a
    // Bot may ask for.
    for name in ["neha:missing", "missing"] {
        let output = run_binary(Path::new(BIN), &["guide", name]).await;
        assert!(!output.status.success(), "{name} was accepted");
        let error = stderr(&output);
        assert!(error.contains(neha::guides::DOC.name), "{name}: {error}");
        for reference in neha::guides::DOC.references {
            assert!(error.contains(reference.name), "{name}: {error}");
        }
    }
}

/// Links the built binary under another name, as the Worker image links `neha`.
fn aliased(name: &str) -> (tempfile::TempDir, std::path::PathBuf) {
    let target = Path::new(BIN)
        .parent()
        .expect("the built binary is in a directory");
    let directory = tempfile::tempdir_in(target).expect("a directory beside the binary");
    let alias = directory.path().join(name);
    if std::fs::hard_link(BIN, &alias).is_err() {
        std::fs::copy(BIN, &alias).expect("a copy of the built Worker binary");
    }
    (directory, alias)
}

#[tokio::test]
async fn the_neha_link_never_defaults_to_the_worker_daemon() {
    // The image installs `neha` as a link to `neha-worker`; a Bot's shell that
    // runs it with no command gets usage, not the daemon it never asked for.
    let name = if cfg!(windows) { "neha.exe" } else { "neha" };
    let (_directory, alias) = aliased(name);
    let output = run_binary(&alias, &[]).await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert!(
        stdout(&output).contains("neha file get"),
        "{}",
        stdout(&output)
    );
    assert!(!stderr(&output).contains("NEHA_WORKER_SPACE_URL"));

    // An unknown command is refused too; only the worker command enters the
    // daemon, which here would name the environment it is missing.
    let output = run_binary(&alias, &["definitely-not-a-command"]).await;
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("unknown command"),
        "{}",
        stderr(&output)
    );
    assert!(!stderr(&output).contains("NEHA_WORKER_SPACE_URL"));
}

#[tokio::test]
async fn the_worker_binary_defaults_to_the_daemon_and_needs_its_container_environment() {
    // The image's ENTRYPOINT names no command, so the bare invocation and the
    // two documented spellings all enter the worker daemon. With no container
    // environment it refuses before connecting anywhere, naming the variable
    // the Supervisor must inject.
    for arguments in [&[][..], &["worker"][..], &["computer", "worker"][..]] {
        let output = run_binary(Path::new(BIN), arguments).await;
        assert!(!output.status.success(), "{arguments:?} started");
        assert!(
            stderr(&output).contains("NEHA_WORKER_SPACE_URL"),
            "{arguments:?}: {}",
            stderr(&output)
        );
    }

    // A malformed Space URL is refused as unusable, still before connecting.
    let mut command = tokio::process::Command::new(BIN);
    clean_environment(&mut command);
    command
        .env("NEHA_WORKER_SPACE_URL", "not-a-url")
        .env("NEHA_WORKER_COMPUTER", Id::new().to_string())
        .env("NEHA_WORKER_TOKEN", "worker-token")
        .arg("worker");
    let output = output_of(command).await;
    assert!(!output.status.success());
    assert!(
        stderr(&output).contains("NEHA_WORKER_SPACE_URL is not usable"),
        "{}",
        stderr(&output)
    );
}

#[tokio::test]
async fn worker_bot_cli_audio_transcribe_posts_to_space_and_formats_timestamps() {
    let stub = StubSpace::start().await;
    let dir = tempfile::tempdir().unwrap();
    let clip = dir.path().join("listening.mp3");
    std::fs::write(&clip, b"fake-mp3-data").unwrap();

    let mut command = tokio::process::Command::new(BIN);
    clean_environment(&mut command);
    command
        .env("NEHA_SPACE_URL", &stub.url)
        .env("NEHA_BOT_TOKEN", "bot-token-123")
        .env("NEHA_CHAT", STUB_CHAT_ID)
        .args(["audio", "transcribe"])
        .arg(&clip)
        .args(["--timestamps", "--language", "en"]);
    let output = output_of(command).await;
    assert!(output.status.success(), "{}", stderr(&output));
    let out = stdout(&output);
    assert!(out.contains("[00:00.00 - 00:01.10] Part one."), "{out}");
    assert!(
        out.contains("[00:01.10 - 00:02.50] Listen carefully."),
        "{out}"
    );

    let mut json_cmd = tokio::process::Command::new(BIN);
    clean_environment(&mut json_cmd);
    json_cmd
        .env("NEHA_SPACE_URL", &stub.url)
        .env("NEHA_BOT_TOKEN", "bot-token-123")
        .env("NEHA_CHAT", STUB_CHAT_ID)
        .args(["audio", "transcribe"])
        .arg(&clip)
        .args(["--timestamps", "--json"]);
    let json_output = output_of(json_cmd).await;
    assert!(json_output.status.success(), "{}", stderr(&json_output));
    let parsed: Value = serde_json::from_str(&stdout(&json_output)).unwrap();
    assert_eq!(parsed["model"], json!("whisper-1"));
    assert_eq!(parsed["segments"].as_array().map(Vec::len), Some(2));

    let requests = stub.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "POST");
    assert!(requests[0].path.starts_with("/api/bot/audio/transcribe?"));
    assert!(requests[0].path.contains("timestamps=1"));
    assert!(requests[0].path.contains("language=en"));
    assert_eq!(
        requests[0].headers.get("content-type").map(String::as_str),
        Some("audio/mpeg")
    );
    assert_eq!(requests[0].body, b"fake-mp3-data");
}

#[tokio::test]
async fn worker_bot_cli_chat_export_fetches_markdown_to_file_and_stdout() {
    let stub = StubSpace::start().await;
    let dir = tempfile::tempdir().unwrap();
    let dest = dir.path().join("archive").join("chat.md");

    let mut to_file = tokio::process::Command::new(BIN);
    clean_environment(&mut to_file);
    to_file
        .env("NEHA_SPACE_URL", &stub.url)
        .env("NEHA_BOT_TOKEN", "bot-token-export")
        .env("NEHA_CHAT", STUB_CHAT_ID)
        .args(["chat", "export", "--out"])
        .arg(&dest);
    let output = output_of(to_file).await;
    assert!(output.status.success(), "{}", stderr(&output));
    assert_eq!(stdout(&output).trim(), dest.display().to_string());
    let saved = std::fs::read_to_string(&dest).unwrap();
    assert!(saved.contains("Hello from Bot export."), "{saved}");

    let mut to_stdout = tokio::process::Command::new(BIN);
    clean_environment(&mut to_stdout);
    to_stdout
        .env("NEHA_SPACE_URL", &stub.url)
        .env("NEHA_BOT_TOKEN", "bot-token-export")
        .env("NEHA_CHAT", STUB_CHAT_ID)
        .args(["chat", "export"]);
    let out = output_of(to_stdout).await;
    assert!(out.status.success(), "{}", stderr(&out));
    assert!(
        stdout(&out).contains("Hello from Bot export."),
        "{}",
        stdout(&out)
    );

    let requests = stub.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].method, "GET");
    assert_eq!(requests[0].path, "/api/bot/export");
}
