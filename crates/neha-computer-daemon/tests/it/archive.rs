//! The `neha-worker` internal archive transfer commands.
//!
//! The tests run the real binary against a stub HTTP object store and a
//! temporary Workspace. They prove the Supervisor transfer contract end to
//! end: the exact `Content-Length` and signed headers on the pre-signed `PUT`,
//! multipart part counts and stdout results, Range resumes and zstd input
//! decoding, the termination log JSON, redirect refusal and credential
//! redaction, the restored files and owners, and fail-closed unpacking.

use std::collections::HashMap;
use std::io::Write as _;
use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::net::TcpListener;

/// The binary Cargo built for the integration test.
const BIN: &str = env!("CARGO_BIN_EXE_neha-worker");

/// One request the stub object store received.
#[derive(Clone, Debug)]
struct Request {
    method: String,
    target: String,
    headers: HashMap<String, String>,
    body: Vec<u8>,
}

/// The stub's answer to one request.
struct Reply {
    status: &'static str,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
    declared_length: Option<usize>,
}

impl Reply {
    fn ok(body: Vec<u8>) -> Self {
        Self {
            status: "200 OK",
            headers: Vec::new(),
            body,
            declared_length: None,
        }
    }

    fn status(status: &'static str) -> Self {
        Self {
            status,
            headers: Vec::new(),
            body: Vec::new(),
            declared_length: None,
        }
    }

    fn redirect(status: &'static str, location: String) -> Self {
        Self {
            status,
            headers: vec![("location".to_owned(), location)],
            body: Vec::new(),
            declared_length: None,
        }
    }

    /// Declares a full response length while sending only part of the body,
    /// imitating a connection that dies mid-download.
    fn truncated(mut self, declared_length: usize) -> Self {
        self.declared_length = Some(declared_length);
        self
    }
}

/// A minimal HTTP/1.1 object store for one test.
struct Stub {
    url: String,
    requests: Arc<Mutex<Vec<Request>>>,
}

impl Stub {
    async fn start(handler: impl Fn(&Request) -> Reply + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let requests = Arc::new(Mutex::new(Vec::new()));
        let recorded = Arc::clone(&requests);
        let handler = Arc::new(handler);
        tokio::spawn(async move {
            loop {
                let Ok((mut socket, _)) = listener.accept().await else {
                    return;
                };
                let recorded = Arc::clone(&recorded);
                let handler = Arc::clone(&handler);
                tokio::spawn(async move {
                    let Some(request) = read_request(&mut socket).await else {
                        return;
                    };
                    let reply = handler(&request);
                    recorded.lock().unwrap().push(request);
                    let content_length = reply.declared_length.unwrap_or(reply.body.len());
                    let mut response = format!(
                        "HTTP/1.1 {}\r\ncontent-length: {}\r\nconnection: close\r\n",
                        reply.status, content_length
                    )
                    .into_bytes();
                    for (name, value) in reply.headers {
                        response.extend_from_slice(format!("{name}: {value}\r\n").as_bytes());
                    }
                    response.extend_from_slice(b"\r\n");
                    response.extend_from_slice(&reply.body);
                    let _ = socket.write_all(&response).await;
                    let _ = socket.shutdown().await;
                });
            }
        });
        Self { url, requests }
    }

    fn requests(&self) -> Vec<Request> {
        self.requests.lock().unwrap().clone()
    }
}

/// Reads one HTTP/1.1 request with its `Content-Length` body.
async fn read_request(socket: &mut tokio::net::TcpStream) -> Option<Request> {
    let mut raw = Vec::new();
    let header_end = loop {
        let mut chunk = [0_u8; 4096];
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        raw.extend_from_slice(&chunk[..read]);
        if let Some(end) = raw.windows(4).position(|window| window == b"\r\n\r\n") {
            break end;
        }
    };
    let head = String::from_utf8(raw[..header_end].to_vec()).ok()?;
    let mut lines = head.split("\r\n");
    let mut request_line = lines.next()?.split_whitespace();
    let method = request_line.next()?.to_owned();
    let target = request_line.next()?.to_owned();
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
        let read = socket.read(&mut chunk).await.ok()?;
        if read == 0 {
            return None;
        }
        raw.extend_from_slice(&chunk[..read]);
    }
    let body = raw[body_start..body_start + length].to_vec();
    Some(Request {
        method,
        target,
        headers,
        body,
    })
}

/// Writes the read-only transfer Secret files the Supervisor mounts.
fn write_transfer(directory: &Path, url: &str, headers: &Value) {
    std::fs::create_dir_all(directory).unwrap();
    std::fs::write(directory.join("url"), format!("{url}\n")).unwrap();
    std::fs::write(
        directory.join("headers"),
        serde_json::to_vec(headers).unwrap(),
    )
    .unwrap();
}

fn write_file(root: &Path, relative: &str, contents: &[u8], mode: u32) {
    let path = root.join(relative);
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(&path, contents).unwrap();
    set_mode(&path, mode);
}

fn set_mode(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Deterministic bytes that gzip cannot shrink, for filling real part sizes.
fn incompressible_bytes(length: usize) -> Vec<u8> {
    let mut bytes = vec![0_u8; length];
    let mut state = 0x1234_5678_9abc_def0_u64;
    for byte in &mut bytes {
        state = state
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        *byte = (state >> 33) as u8;
    }
    bytes
}

fn file_mode(path: &Path) -> u32 {
    std::fs::symlink_metadata(path)
        .unwrap()
        .permissions()
        .mode()
        & 0o777
}

fn sha256_hex(bytes: &[u8]) -> String {
    const DIGITS: &[u8; 16] = b"0123456789abcdef";
    let digest = Sha256::digest(bytes);
    let mut text = String::with_capacity(64);
    for byte in digest {
        text.push(char::from(DIGITS[usize::from(byte >> 4)]));
        text.push(char::from(DIGITS[usize::from(byte & 0x0f)]));
    }
    text
}

fn output_text(output: &std::process::Output) -> String {
    format!(
        "{}{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

async fn run_binary(
    binary: &Path,
    arguments: &[&str],
    environment: &[(&str, &str)],
) -> std::process::Output {
    let mut command = tokio::process::Command::new(binary);
    command.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    for (name, value) in environment {
        command.env(name, value);
    }
    command.args(arguments);
    command.kill_on_drop(true);
    tokio::time::timeout(Duration::from_secs(30), command.output())
        .await
        .expect("the Worker binary did not answer")
        .expect("the Worker binary did not start")
}

async fn run_worker(arguments: &[&str], environment: &[(&str, &str)]) -> std::process::Output {
    run_binary(Path::new(BIN), arguments, environment).await
}

/// Links the built binary under another name, as the Worker image links `neha`.
fn aliased(name: &str) -> (tempfile::TempDir, PathBuf) {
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

/// One tar entry written with raw header bytes: name, type, link target, data.
type RawEntry<'a> = (&'a [u8], tar::EntryType, Option<&'a [u8]>, &'a [u8]);

/// Builds a tar with raw headers so tests can express malicious entries.
fn raw_tar(entries: &[RawEntry<'_>]) -> Vec<u8> {
    let mut builder = tar::Builder::new(Vec::new());
    for (name, kind, link, data) in entries {
        let mut header = tar::Header::new_gnu();
        header.set_entry_type(*kind);
        header.set_mode(if *kind == tar::EntryType::Directory {
            0o755
        } else {
            0o644
        });
        header.set_size(data.len() as u64);
        header.set_mtime(0);
        header.set_uid(0);
        header.set_gid(0);
        {
            let old = header.as_old_mut();
            old.name[..name.len()].copy_from_slice(name);
            if let Some(link) = link {
                old.linkname[..link.len()].copy_from_slice(link);
            }
        }
        header.set_cksum();
        builder.append(&header, *data).unwrap();
    }
    builder.into_inner().unwrap()
}

/// Builds a `tar.gz` with raw headers so tests can express malicious entries.
fn raw_archive(entries: &[RawEntry<'_>]) -> Vec<u8> {
    let tar = raw_tar(entries);
    let mut encoder = flate2::GzBuilder::new()
        .mtime(0)
        .write(Vec::new(), flate2::Compression::default());
    encoder.write_all(&tar).unwrap();
    encoder.finish().unwrap()
}

#[tokio::test]
async fn pack_and_unpack_round_trip_through_the_worker_binary() {
    let source = tempfile::tempdir().unwrap();
    write_file(source.path(), "docs/readme.md", b"hello workspace\n", 0o644);
    write_file(source.path(), "bin/tool", b"#!/bin/sh\necho hi\n", 0o755);
    write_file(source.path(), "private.txt", b"secret\n", 0o640);
    write_file(source.path(), ".browser/Cookies", b"cookie\n", 0o600);
    let tag = b"Signature: 8a477f597d28d172789f06886806bc55\n# rebuild on demand\n";
    write_file(source.path(), "build/CACHEDIR.TAG", tag, 0o644);
    write_file(source.path(), "build/artifact", b"cached", 0o644);
    write_file(source.path(), ".cache/uv/pkg", b"cached", 0o644);
    write_file(source.path(), "bot/.npm/_cacache/pkg", b"cached", 0o644);
    write_file(source.path(), "bot/target/tool", b"tool", 0o755);
    write_file(source.path(), "bot/.venv/bin/python", b"python", 0o755);
    std::fs::hard_link(
        source.path().join("docs/readme.md"),
        source.path().join("hard.txt"),
    )
    .unwrap();
    std::os::unix::fs::symlink("readme.md", source.path().join("docs/link")).unwrap();
    std::os::unix::fs::symlink(
        "/tmp/old-singleton",
        source.path().join(".browser/SingletonLock"),
    )
    .unwrap();
    std::os::unix::fs::symlink("../../outside", source.path().join("escape")).unwrap();
    let _listener =
        std::os::unix::net::UnixListener::bind(source.path().join(".browser/SingletonSocket"))
            .unwrap();
    std::fs::create_dir(source.path().join("a")).unwrap();
    std::fs::create_dir(source.path().join("dir")).unwrap();
    std::os::unix::fs::symlink("../a", source.path().join("dir/b")).unwrap();
    std::os::unix::fs::symlink("dir/b/../..", source.path().join("escape_chain")).unwrap();
    write_file(source.path(), "node_modules/pkg/tool.js", b"tool\n", 0o755);
    std::fs::create_dir_all(source.path().join("node_modules/.bin")).unwrap();
    std::os::unix::fs::symlink(
        "../pkg/tool.js",
        source.path().join("node_modules/.bin/tool"),
    )
    .unwrap();
    set_mode(&source.path().join("docs"), 0o750);

    let put = Stub::start(|_| Reply::ok(Vec::new())).await;
    let pack_xfer = tempfile::tempdir().unwrap();
    write_transfer(
        pack_xfer.path(),
        &format!(
            "{}/bucket/gen-1.tar.gz?X-Amz-Signature=put-secret-signature",
            put.url
        ),
        &json!({
            "authorization": "AWS4-HMAC-SHA256 put-secret-credential",
            "x-amz-server-side-encryption": "aws:kms",
            "x-amz-server-side-encryption-aws-kms-key-id": "put-secret-kms-key",
        }),
    );
    let logs = tempfile::tempdir().unwrap();
    let termination_log = logs.path().join("termination-log");
    let pack_environment = [
        ("NEHA_XFER_DIR", pack_xfer.path().to_str().unwrap()),
        (
            "NEHA_XFER_TERMINATION_LOG",
            termination_log.to_str().unwrap(),
        ),
        ("NEHA_XFER_WORKSPACE", source.path().to_str().unwrap()),
    ];

    let output = run_worker(&["--internal-archive-pack"], &pack_environment).await;
    assert!(output.status.success(), "{}", output_text(&output));
    let text = output_text(&output);
    for secret in [
        "put-secret-signature",
        "put-secret-credential",
        "put-secret-kms-key",
        "authorization",
        "http://",
    ] {
        assert!(
            !text.contains(secret),
            "pack output leaked {secret:?}: {text}"
        );
    }

    let requests = put.requests();
    assert_eq!(requests.len(), 1);
    let upload = &requests[0];
    assert_eq!(upload.method, "PUT");
    assert_eq!(
        upload.target,
        "/bucket/gen-1.tar.gz?X-Amz-Signature=put-secret-signature"
    );
    let expected_length = upload.body.len().to_string();
    assert_eq!(
        upload.headers.get("content-length").map(String::as_str),
        Some(expected_length.as_str())
    );
    assert!(
        !upload.headers.contains_key("transfer-encoding"),
        "the upload must carry an exact Content-Length, not chunked framing"
    );
    assert_eq!(
        upload.headers.get("authorization").map(String::as_str),
        Some("AWS4-HMAC-SHA256 put-secret-credential")
    );
    assert_eq!(
        upload
            .headers
            .get("x-amz-server-side-encryption")
            .map(String::as_str),
        Some("aws:kms")
    );
    assert_eq!(
        upload
            .headers
            .get("x-amz-server-side-encryption-aws-kms-key-id")
            .map(String::as_str),
        Some("put-secret-kms-key")
    );
    assert_eq!(&upload.body[..3], &[0x1f, 0x8b, 8]);

    let digest = sha256_hex(&upload.body);
    let termination = std::fs::read(&termination_log).unwrap();
    assert_eq!(
        String::from_utf8(termination).unwrap(),
        format!(
            "{{\"sha256\":\"{digest}\",\"bytes\":{}}}",
            upload.body.len()
        )
    );

    // Cache churn must not change a second process's archive or checksum.
    write_file(source.path(), "build/artifact", b"rebuilt", 0o644);
    write_file(source.path(), "bot/.npm/_cacache/extra", b"new", 0o644);
    let output = run_worker(&["--internal-archive-pack"], &pack_environment).await;
    assert!(output.status.success(), "{}", output_text(&output));
    let requests = put.requests();
    assert_eq!(requests.len(), 2);
    assert_eq!(requests[0].body, requests[1].body);

    // Unpack the captured archive into a fresh Workspace through the binary.
    let served = requests[0].body.clone();
    let get = Stub::start(move |_| Reply::ok(served.clone())).await;
    let unpack_xfer = tempfile::tempdir().unwrap();
    write_transfer(
        unpack_xfer.path(),
        &format!(
            "{}/bucket/gen-1.tar.gz?X-Amz-Signature=get-secret-signature",
            get.url
        ),
        &json!({
            "authorization": "AWS4-HMAC-SHA256 get-secret-credential",
            "x-amz-server-side-encryption": "aws:kms",
        }),
    );
    let target = tempfile::tempdir().unwrap();
    write_file(target.path(), "stale.txt", b"stale", 0o644);
    let unpack_environment = [
        ("NEHA_XFER_DIR", unpack_xfer.path().to_str().unwrap()),
        ("NEHA_XFER_WORKSPACE", target.path().to_str().unwrap()),
        ("NEHA_XFER_SHA256", digest.as_str()),
    ];
    let output = run_worker(&["--internal-archive-unpack"], &unpack_environment).await;
    assert!(output.status.success(), "{}", output_text(&output));
    let text = output_text(&output);
    for secret in [
        "get-secret-signature",
        "get-secret-credential",
        "authorization",
        "http://",
    ] {
        assert!(
            !text.contains(secret),
            "unpack output leaked {secret:?}: {text}"
        );
    }

    let requests = get.requests();
    assert_eq!(requests.len(), 1);
    let download = &requests[0];
    assert_eq!(download.method, "GET");
    assert_eq!(
        download.headers.get("authorization").map(String::as_str),
        Some("AWS4-HMAC-SHA256 get-secret-credential")
    );
    assert_eq!(
        download
            .headers
            .get("x-amz-server-side-encryption")
            .map(String::as_str),
        Some("aws:kms")
    );

    assert!(!target.path().join("stale.txt").exists());
    assert_eq!(
        std::fs::read(target.path().join("build/CACHEDIR.TAG")).unwrap(),
        tag
    );
    for path in ["build/artifact", ".cache", "bot/.npm/_cacache"] {
        assert!(!target.path().join(path).exists(), "restored {path}");
    }
    assert_eq!(
        std::fs::read(target.path().join("bot/target/tool")).unwrap(),
        b"tool"
    );
    assert_eq!(
        std::fs::read(target.path().join("bot/.venv/bin/python")).unwrap(),
        b"python"
    );
    assert_eq!(
        std::fs::read(target.path().join("docs/readme.md")).unwrap(),
        b"hello workspace\n"
    );
    assert_eq!(
        std::fs::read(target.path().join("hard.txt")).unwrap(),
        b"hello workspace\n"
    );
    assert_eq!(
        std::fs::symlink_metadata(target.path().join("hard.txt"))
            .unwrap()
            .nlink(),
        1,
        "a hard link restores as an independent regular file"
    );
    assert_eq!(file_mode(&target.path().join("bin/tool")), 0o755);
    assert_eq!(file_mode(&target.path().join("docs")), 0o750);
    assert_eq!(file_mode(&target.path().join("docs/readme.md")), 0o644);
    assert_eq!(file_mode(&target.path().join("private.txt")), 0o640);
    assert_eq!(
        std::fs::read_link(target.path().join("docs/link")).unwrap(),
        PathBuf::from("readme.md")
    );
    assert_eq!(
        std::fs::read(target.path().join(".browser/Cookies")).unwrap(),
        b"cookie\n"
    );
    assert!(!target.path().join(".browser/SingletonLock").exists());
    assert!(!target.path().join(".browser/SingletonSocket").exists());
    assert!(!target.path().join("escape").exists());
    assert!(!target.path().join("escape_chain").exists());
    assert_eq!(
        std::fs::read_link(target.path().join("dir/b")).unwrap(),
        PathBuf::from("../a")
    );
    assert_eq!(
        std::fs::read_link(target.path().join("node_modules/.bin/tool")).unwrap(),
        PathBuf::from("../pkg/tool.js")
    );
    assert_eq!(
        std::fs::read(target.path().join("node_modules/pkg/tool.js")).unwrap(),
        b"tool\n"
    );

    // SAFETY: `geteuid` and `getegid` are read-only syscalls.
    #[allow(unsafe_code)]
    let (euid, egid) = unsafe { (libc::geteuid(), libc::getegid()) };
    for relative in [
        "docs/readme.md",
        "bin/tool",
        "docs/link",
        "docs",
        ".browser",
    ] {
        let metadata = std::fs::symlink_metadata(target.path().join(relative)).unwrap();
        if euid == 0 {
            assert_eq!(
                (metadata.uid(), metadata.gid()),
                (10_001, 10_001),
                "{relative} is owned by the Worker"
            );
        } else {
            assert_eq!(
                (metadata.uid(), metadata.gid()),
                (euid, egid),
                "{relative} keeps the unprivileged creator's owner"
            );
        }
    }
}

#[tokio::test]
async fn multipart_packing_uploads_exact_parts_and_reports_the_result_on_stdout() {
    let source = tempfile::tempdir().unwrap();
    write_file(
        source.path(),
        "payload.bin",
        &incompressible_bytes(4096),
        0o644,
    );

    let put = Stub::start(|_| Reply::ok(Vec::new())).await;
    let part_size = 1024_u64;
    let part_count = 8_usize;
    let parts: Vec<Value> = (1..=part_count)
        .map(|index| {
            json!({
                "uri": format!(
                    "{}/bucket/part-{index}?X-Amz-Signature=part-{index}-secret",
                    put.url
                ),
                "headers": {
                    "authorization": format!("AWS4-HMAC-SHA256 part-{index}-credential"),
                },
            })
        })
        .collect();
    let xfer = tempfile::tempdir().unwrap();
    std::fs::write(
        xfer.path().join("parts.json"),
        serde_json::to_vec(&json!({
            "part_size_bytes": part_size,
            "multipart_parts": parts,
        }))
        .unwrap(),
    )
    .unwrap();
    let logs = tempfile::tempdir().unwrap();
    // Docker's read-only rootfs has no termination log: the result must be one
    // JSON line on stdout, and this path must never be opened for writing.
    let termination_log = logs.path().join("missing/termination-log");
    let output = run_worker(
        &["--internal-archive-pack"],
        &[
            ("NEHA_XFER_DIR", xfer.path().to_str().unwrap()),
            (
                "NEHA_XFER_TERMINATION_LOG",
                termination_log.to_str().unwrap(),
            ),
            ("NEHA_XFER_WORKSPACE", source.path().to_str().unwrap()),
            ("NEHA_XFER_RESULT", "stdout"),
        ],
    )
    .await;
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(!termination_log.exists());

    let stdout = String::from_utf8(output.stdout.clone()).unwrap();
    let result = stdout
        .lines()
        .find_map(|line| serde_json::from_str::<Value>(line).ok())
        .expect("the pack result is one JSON line");
    let count = usize::try_from(result["parts"].as_u64().unwrap()).unwrap();
    assert!(count > 1 && count < part_count, "{result}");

    let mut bodies = vec![None; part_count];
    for request in put.requests() {
        assert_eq!(request.method, "PUT");
        let (_, after) = request.target.split_once("/part-").expect("a part URL");
        let number: usize = after
            .split('?')
            .next()
            .unwrap()
            .parse()
            .expect("a part number");
        let expected = format!("AWS4-HMAC-SHA256 part-{number}-credential");
        assert_eq!(
            request.headers.get("authorization").map(String::as_str),
            Some(expected.as_str())
        );
        let length: u64 = request
            .headers
            .get("content-length")
            .expect("a Content-Length")
            .parse()
            .unwrap();
        assert_eq!(length, request.body.len() as u64);
        assert!(!request.headers.contains_key("transfer-encoding"));
        assert!(bodies[number - 1].replace(request.body.clone()).is_none());
    }
    assert_eq!(
        result["parts"].as_u64(),
        Some(put.requests().len() as u64),
        "every reported part was uploaded exactly once"
    );

    let mut archive = Vec::new();
    for (number, slot) in bodies.iter().take(count).enumerate() {
        let body = slot.as_ref().expect("an uploaded part");
        if number + 1 < count {
            assert_eq!(body.len() as u64, part_size);
        } else {
            assert!(!body.is_empty() && body.len() as u64 <= part_size);
        }
        archive.extend_from_slice(body);
    }
    assert!(
        bodies[count..].iter().all(Option::is_none),
        "unused pre-signed parts stay untouched"
    );
    assert_eq!(&archive[..3], &[0x1f, 0x8b, 8], "packing stays gzip");
    let digest = sha256_hex(&archive);
    assert_eq!(result["sha256"].as_str(), Some(digest.as_str()));
    assert_eq!(result["bytes"].as_u64(), Some(archive.len() as u64));

    let text = output_text(&output);
    for secret in ["secret", "credential", "http://"] {
        assert!(
            !text.contains(secret),
            "the result leaked {secret:?}: {text}"
        );
    }
}

#[tokio::test]
async fn multipart_packing_respects_its_manifest_capacity() {
    let source = tempfile::tempdir().unwrap();
    write_file(
        source.path(),
        "payload.bin",
        &incompressible_bytes(4096),
        0o644,
    );
    let put = Stub::start(|_| Reply::ok(Vec::new())).await;
    let xfer = tempfile::tempdir().unwrap();
    std::fs::write(
        xfer.path().join("parts.json"),
        serde_json::to_vec(&json!({
            "part_size_bytes": 512,
            "multipart_parts": [{
                "uri": format!("{}/bucket/part-1?X-Amz-Signature=limit-secret", put.url),
                "headers": {},
            }],
        }))
        .unwrap(),
    )
    .unwrap();
    let logs = tempfile::tempdir().unwrap();
    let termination_log = logs.path().join("termination-log");
    let output = run_worker(
        &["--internal-archive-pack"],
        &[
            ("NEHA_XFER_DIR", xfer.path().to_str().unwrap()),
            (
                "NEHA_XFER_TERMINATION_LOG",
                termination_log.to_str().unwrap(),
            ),
            ("NEHA_XFER_WORKSPACE", source.path().to_str().unwrap()),
        ],
    )
    .await;
    let text = output_text(&output);
    assert_eq!(
        output.status.code(),
        Some(75),
        "expected the archive_too_large status: {text}"
    );
    assert!(text.contains("archive_too_large"), "{text}");
    assert!(!termination_log.exists());
    assert!(
        put.requests().len() <= 1,
        "a one-part manifest cannot upload beyond its capacity"
    );
    assert!(!text.contains("limit-secret") && !text.contains("http://"));
}

#[tokio::test]
async fn a_bad_multipart_manifest_never_falls_back_to_the_single_put() {
    let source = tempfile::tempdir().unwrap();
    write_file(source.path(), "note.txt", b"hello", 0o644);
    let decoy = Stub::start(|_| Reply::ok(Vec::new())).await;
    let xfer = tempfile::tempdir().unwrap();
    write_transfer(
        xfer.path(),
        &format!(
            "{}/bucket/single?X-Amz-Signature=fallback-secret",
            decoy.url
        ),
        &json!({"authorization": "AWS4-HMAC-SHA256 fallback-credential"}),
    );
    let logs = tempfile::tempdir().unwrap();
    let termination_log = logs.path().join("termination-log");
    let environment = [
        ("NEHA_XFER_DIR", xfer.path().to_str().unwrap()),
        (
            "NEHA_XFER_TERMINATION_LOG",
            termination_log.to_str().unwrap(),
        ),
        ("NEHA_XFER_WORKSPACE", source.path().to_str().unwrap()),
    ];
    let valid_uri = format!("{}/bucket/part-1?X-Amz-Signature=part-secret", decoy.url);
    let manifests = [
        ("malformed JSON", b"{".to_vec()),
        (
            "zero part size",
            serde_json::to_vec(&json!({
                "part_size_bytes": 0,
                "multipart_parts": [{"uri": valid_uri.clone(), "headers": {}}],
            }))
            .unwrap(),
        ),
        (
            "no parts",
            serde_json::to_vec(&json!({
                "part_size_bytes": 1024,
                "multipart_parts": [],
            }))
            .unwrap(),
        ),
        (
            "one bad part",
            serde_json::to_vec(&json!({
                "part_size_bytes": 1024,
                "multipart_parts": [
                    {"uri": valid_uri.clone(), "headers": {}},
                    {"uri": "http://user:pass@example.test/part", "headers": {}},
                ],
            }))
            .unwrap(),
        ),
    ];
    for (name, manifest) in manifests {
        std::fs::write(xfer.path().join("parts.json"), manifest).unwrap();
        let output = run_worker(&["--internal-archive-pack"], &environment).await;
        assert!(!output.status.success(), "{name} was accepted");
        assert!(
            decoy.requests().is_empty(),
            "{name} fell back to the single PUT"
        );
        assert!(!termination_log.exists(), "{name} wrote success metadata");
        let text = output_text(&output);
        assert!(
            !text.contains("fallback-secret")
                && !text.contains("part-secret")
                && !text.contains("user:pass")
                && !text.contains("http://"),
            "{name} leaked transfer credentials: {text}"
        );
    }
}

#[tokio::test]
async fn restore_resumes_a_broken_download_from_the_interrupted_byte() {
    let archive = raw_archive(&[(
        b"kept.txt",
        tar::EntryType::Regular,
        None,
        b"resumed content",
    )]);
    let total = archive.len();
    let split = total / 2;
    let served = archive.clone();
    let stub = Stub::start(move |request| {
        if request.headers.contains_key("range") {
            Reply {
                status: "206 Partial Content",
                headers: vec![(
                    "content-range".to_owned(),
                    format!("bytes {split}-{}/{total}", total - 1),
                )],
                body: served[split..].to_vec(),
                declared_length: None,
            }
        } else {
            Reply::ok(served[..split].to_vec()).truncated(total)
        }
    })
    .await;
    let xfer = tempfile::tempdir().unwrap();
    write_transfer(
        xfer.path(),
        &format!("{}/bucket/object?X-Amz-Signature=resume-secret", stub.url),
        &json!({"authorization": "AWS4-HMAC-SHA256 resume-credential"}),
    );
    let target = tempfile::tempdir().unwrap();
    write_file(target.path(), "stale.txt", b"stale", 0o644);
    let expected = sha256_hex(&archive);
    let output = run_worker(
        &["--internal-archive-unpack"],
        &[
            ("NEHA_XFER_DIR", xfer.path().to_str().unwrap()),
            ("NEHA_XFER_WORKSPACE", target.path().to_str().unwrap()),
            ("NEHA_XFER_SHA256", expected.as_str()),
        ],
    )
    .await;
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(!target.path().join("stale.txt").exists());
    assert_eq!(
        std::fs::read(target.path().join("kept.txt")).unwrap(),
        b"resumed content"
    );
    let requests = stub.requests();
    assert_eq!(requests.len(), 2);
    assert!(!requests[0].headers.contains_key("range"));
    assert_eq!(
        requests[1].headers.get("range").map(String::as_str),
        Some(format!("bytes={split}-").as_str())
    );
    assert_eq!(
        requests[1].headers.get("authorization").map(String::as_str),
        Some("AWS4-HMAC-SHA256 resume-credential")
    );
    let text = output_text(&output);
    for secret in ["resume-secret", "resume-credential", "http://"] {
        assert!(
            !text.contains(secret),
            "the restore leaked {secret:?}: {text}"
        );
    }
}

#[tokio::test]
async fn restore_refuses_bad_range_responses_and_stops_after_three_resumes() {
    #[derive(Clone, Copy)]
    enum BrokenRange {
        WrongStart,
        WrongTotal,
        Redirect,
        AlwaysTruncated,
    }

    let archive = raw_archive(&[(b"kept.txt", tar::EntryType::Regular, None, b"payload")]);
    let total = archive.len();
    let split = total / 2;
    let expected = sha256_hex(&archive);
    let xfer = tempfile::tempdir().unwrap();
    for (case, name) in [
        (BrokenRange::WrongStart, "a wrong Content-Range start"),
        (BrokenRange::WrongTotal, "a wrong Content-Range total"),
        (BrokenRange::Redirect, "a redirected resume"),
        (
            BrokenRange::AlwaysTruncated,
            "an endlessly truncated download",
        ),
    ] {
        let redirect_target = Stub::start(|_| Reply::ok(Vec::new())).await;
        let redirect_url = redirect_target.url.clone();
        let served = archive.clone();
        let stub = Stub::start(move |request| {
            let Some(range) = request.headers.get("range") else {
                return Reply::ok(served[..split].to_vec()).truncated(total);
            };
            let offset: usize = range
                .strip_prefix("bytes=")
                .and_then(|value| value.strip_suffix('-'))
                .and_then(|value| value.parse().ok())
                .unwrap_or(split);
            match case {
                BrokenRange::WrongStart => Reply {
                    status: "206 Partial Content",
                    headers: vec![(
                        "content-range".to_owned(),
                        format!("bytes {}-{}/{total}", offset + 1, total - 1),
                    )],
                    body: served[offset..].to_vec(),
                    declared_length: None,
                },
                BrokenRange::WrongTotal => Reply {
                    status: "206 Partial Content",
                    headers: vec![(
                        "content-range".to_owned(),
                        format!(
                            "bytes {offset}-{}/{wrong_total}",
                            total - 1,
                            wrong_total = total + 1
                        ),
                    )],
                    body: served[offset..].to_vec(),
                    declared_length: None,
                },
                BrokenRange::Redirect => Reply::redirect(
                    "302 Found",
                    format!("{redirect_url}/stolen?X-Amz-Signature=unknown"),
                ),
                BrokenRange::AlwaysTruncated => Reply {
                    status: "206 Partial Content",
                    headers: vec![(
                        "content-range".to_owned(),
                        format!("bytes {offset}-{}/{total}", total - 1),
                    )],
                    body: served[offset..offset + 1].to_vec(),
                    declared_length: Some(total - offset),
                },
            }
        })
        .await;
        write_transfer(
            xfer.path(),
            &format!("{}/bucket/object?X-Amz-Signature=resume-secret", stub.url),
            &json!({"authorization": "AWS4-HMAC-SHA256 resume-credential"}),
        );
        let target = tempfile::tempdir().unwrap();
        write_file(target.path(), "stale.txt", b"stale", 0o644);
        let output = run_worker(
            &["--internal-archive-unpack"],
            &[
                ("NEHA_XFER_DIR", xfer.path().to_str().unwrap()),
                ("NEHA_XFER_WORKSPACE", target.path().to_str().unwrap()),
                ("NEHA_XFER_SHA256", expected.as_str()),
            ],
        )
        .await;
        assert!(!output.status.success(), "{name} was accepted");
        assert!(
            redirect_target.requests().is_empty(),
            "{name} followed a redirect"
        );
        let expected_requests = if matches!(case, BrokenRange::AlwaysTruncated) {
            4
        } else {
            2
        };
        assert_eq!(stub.requests().len(), expected_requests, "{name}");
        assert!(
            std::fs::read_dir(target.path()).unwrap().next().is_none(),
            "{name} left files behind"
        );
        let text = output_text(&output);
        assert!(
            !text.contains("resume-secret")
                && !text.contains("resume-credential")
                && !text.contains("http://"),
            "{name} leaked transfer credentials: {text}"
        );
    }
}

#[tokio::test]
async fn unpack_decodes_a_zstd_input_archive() {
    let tar = raw_tar(&[(b"kept.txt", tar::EntryType::Regular, None, b"zstd payload")]);
    let archive = zstd::stream::encode_all(tar.as_slice(), 0).unwrap();
    assert_eq!(&archive[..4], &[0x28, 0xb5, 0x2f, 0xfd]);
    let served = archive.clone();
    let stub = Stub::start(move |_| Reply::ok(served.clone())).await;
    let xfer = tempfile::tempdir().unwrap();
    write_transfer(
        xfer.path(),
        &format!("{}/bucket/object?X-Amz-Signature=zstd-secret", stub.url),
        &json!({"authorization": "AWS4-HMAC-SHA256 zstd-credential"}),
    );
    let target = tempfile::tempdir().unwrap();
    let expected = sha256_hex(&archive);
    let output = run_worker(
        &["--internal-archive-unpack"],
        &[
            ("NEHA_XFER_DIR", xfer.path().to_str().unwrap()),
            ("NEHA_XFER_WORKSPACE", target.path().to_str().unwrap()),
            ("NEHA_XFER_SHA256", expected.as_str()),
        ],
    )
    .await;
    assert!(output.status.success(), "{}", output_text(&output));
    assert_eq!(
        std::fs::read(target.path().join("kept.txt")).unwrap(),
        b"zstd payload"
    );
    assert_eq!(stub.requests().len(), 1);
}

#[tokio::test]
async fn failures_never_follow_redirects_or_leak_transfer_credentials() {
    let source = tempfile::tempdir().unwrap();
    write_file(source.path(), "note.txt", b"hello", 0o644);
    let destination = Stub::start(|_| Reply::ok(Vec::new())).await;
    let redirect_location = format!("{}/stolen?X-Amz-Signature=unknown", destination.url);
    let redirect =
        Stub::start(move |_| Reply::redirect("302 Found", redirect_location.clone())).await;
    let xfer = tempfile::tempdir().unwrap();
    let logs = tempfile::tempdir().unwrap();
    let termination_log = logs.path().join("termination-log");
    let environment = [
        ("NEHA_XFER_DIR", xfer.path().to_str().unwrap()),
        (
            "NEHA_XFER_TERMINATION_LOG",
            termination_log.to_str().unwrap(),
        ),
        ("NEHA_XFER_WORKSPACE", source.path().to_str().unwrap()),
    ];

    write_transfer(
        xfer.path(),
        &format!(
            "{}/bucket/object?X-Amz-Signature=redirect-secret",
            redirect.url
        ),
        &json!({
            "authorization": "AWS4-HMAC-SHA256 redirect-secret-credential",
            "x-amz-server-side-encryption-aws-kms-key-id": "redirect-kms-secret",
        }),
    );
    let output = run_worker(&["--internal-archive-pack"], &environment).await;
    assert!(!output.status.success());
    assert_eq!(redirect.requests().len(), 1);
    assert!(
        destination.requests().is_empty(),
        "the upload must not follow a redirect"
    );
    assert!(
        !termination_log.exists(),
        "a failed pack writes no success metadata"
    );
    let text = output_text(&output);
    for secret in [
        "redirect-secret",
        "redirect-kms-secret",
        "http://",
        "authorization",
    ] {
        assert!(
            !text.contains(secret),
            "redirect failure leaked {secret:?}: {text}"
        );
    }

    let forbidden = Stub::start(|_| Reply::status("403 Forbidden")).await;
    write_transfer(
        xfer.path(),
        &format!(
            "{}/bucket/object?X-Amz-Signature=forbidden-secret",
            forbidden.url
        ),
        &json!({"authorization": "AWS4-HMAC-SHA256 forbidden-secret-credential"}),
    );
    let output = run_worker(&["--internal-archive-pack"], &environment).await;
    assert!(!output.status.success());
    assert_eq!(forbidden.requests().len(), 1);
    let text = output_text(&output);
    for secret in ["forbidden-secret", "http://"] {
        assert!(
            !text.contains(secret),
            "rejected upload leaked {secret:?}: {text}"
        );
    }

    let closing = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let closing_address = closing.local_addr().unwrap();
    tokio::spawn(async move {
        while let Ok((socket, _)) = closing.accept().await {
            drop(socket);
        }
    });
    write_transfer(
        xfer.path(),
        &format!("http://{closing_address}/bucket/object?X-Amz-Signature=unreachable-secret"),
        &json!({"authorization": "AWS4-HMAC-SHA256 unreachable-secret-credential"}),
    );
    let output = run_worker(&["--internal-archive-pack"], &environment).await;
    assert!(!output.status.success());
    let text = output_text(&output);
    for secret in ["unreachable-secret", "http://"] {
        assert!(
            !text.contains(secret),
            "connection failure leaked {secret:?}: {text}"
        );
    }
    assert!(!termination_log.exists());

    // A GET redirect is refused too, without contacting its target.
    write_transfer(
        xfer.path(),
        &format!(
            "{}/bucket/object?X-Amz-Signature=get-redirect-secret",
            redirect.url
        ),
        &json!({"authorization": "AWS4-HMAC-SHA256 get-redirect-secret-credential"}),
    );
    let expected = sha256_hex(b"unused");
    let output = run_worker(
        &["--internal-archive-unpack"],
        &[
            ("NEHA_XFER_DIR", xfer.path().to_str().unwrap()),
            ("NEHA_XFER_WORKSPACE", source.path().to_str().unwrap()),
            ("NEHA_XFER_SHA256", expected.as_str()),
        ],
    )
    .await;
    assert!(!output.status.success());
    assert!(
        destination.requests().is_empty(),
        "the download must not follow a redirect"
    );
    let text = output_text(&output);
    for secret in ["get-redirect-secret", "http://"] {
        assert!(
            !text.contains(secret),
            "redirected download leaked {secret:?}: {text}"
        );
    }
}

#[tokio::test]
async fn unpack_fails_closed_and_clears_the_workspace_on_bad_digest_or_malicious_archives() {
    let payload: &[u8] = b"data";
    let mut trailing = raw_archive(&[(b"keep.txt", tar::EntryType::Regular, None, payload)]);
    trailing.extend_from_slice(b"trailing garbage after gzip");
    let cases: Vec<(&str, Vec<u8>)> = vec![
        (
            "partial then traversal",
            raw_archive(&[
                (b"partial.txt", tar::EntryType::Regular, None, payload),
                (b"../escaped.txt", tar::EntryType::Regular, None, payload),
            ]),
        ),
        (
            "absolute path",
            raw_archive(&[(b"/tmp/escaped.txt", tar::EntryType::Regular, None, payload)]),
        ),
        (
            "escaping symlink",
            raw_archive(&[(
                b"link",
                tar::EntryType::Symlink,
                Some(b"../../outside"),
                b"",
            )]),
        ),
        (
            "order bypass escape first",
            raw_archive(&[
                (b"a", tar::EntryType::Directory, None, b""),
                (b"dir", tar::EntryType::Directory, None, b""),
                (
                    b"escape",
                    tar::EntryType::Symlink,
                    Some(b"dir/b/../.."),
                    b"",
                ),
                (b"dir/b", tar::EntryType::Symlink, Some(b"../a"), b""),
            ]),
        ),
        (
            "order bypass escape last",
            raw_archive(&[
                (b"a", tar::EntryType::Directory, None, b""),
                (b"dir", tar::EntryType::Directory, None, b""),
                (b"dir/b", tar::EntryType::Symlink, Some(b"../a"), b""),
                (
                    b"escape",
                    tar::EntryType::Symlink,
                    Some(b"dir/b/../.."),
                    b"",
                ),
            ]),
        ),
        ("trailing data after gzip", trailing),
        (
            "out-of-volume hard link",
            raw_archive(&[(b"hard", tar::EntryType::Link, Some(b"../../outside"), b"")]),
        ),
        (
            "character device",
            raw_archive(&[(b"dev", tar::EntryType::Char, None, b"")]),
        ),
    ];
    for (name, archive) in cases {
        let base = tempfile::tempdir().unwrap();
        let workspace = base.path().join("workspace");
        std::fs::create_dir(&workspace).unwrap();
        write_file(&workspace, "stale.txt", b"stale", 0o644);
        let served = archive.clone();
        let stub = Stub::start(move |_| Reply::ok(served.clone())).await;
        let xfer = tempfile::tempdir().unwrap();
        write_transfer(
            xfer.path(),
            &format!(
                "{}/bucket/object?X-Amz-Signature=malicious-secret",
                stub.url
            ),
            &json!({"authorization": "AWS4-HMAC-SHA256 malicious-secret-credential"}),
        );
        let digest = sha256_hex(&archive);
        let output = run_worker(
            &["--internal-archive-unpack"],
            &[
                ("NEHA_XFER_DIR", xfer.path().to_str().unwrap()),
                ("NEHA_XFER_WORKSPACE", workspace.to_str().unwrap()),
                ("NEHA_XFER_SHA256", digest.as_str()),
            ],
        )
        .await;
        assert!(!output.status.success(), "{name} was accepted");
        assert!(
            std::fs::read_dir(&workspace).unwrap().next().is_none(),
            "{name} left files behind"
        );
        assert!(
            !base.path().join("escaped.txt").exists(),
            "{name} escaped the workspace"
        );
        let text = output_text(&output);
        assert!(
            !text.contains("malicious-secret") && !text.contains("http://"),
            "{name} leaked transfer credentials: {text}"
        );
    }

    // A valid archive whose stream does not match NEHA_XFER_SHA256 is rejected.
    let good = raw_archive(&[(b"keep.txt", tar::EntryType::Regular, None, payload)]);
    let served = good.clone();
    let stub = Stub::start(move |_| Reply::ok(served.clone())).await;
    let xfer = tempfile::tempdir().unwrap();
    write_transfer(
        xfer.path(),
        &format!("{}/bucket/object?X-Amz-Signature=mismatch-secret", stub.url),
        &json!({"authorization": "AWS4-HMAC-SHA256 mismatch-secret-credential"}),
    );
    let workspace = tempfile::tempdir().unwrap();
    write_file(workspace.path(), "stale.txt", b"stale", 0o644);
    let expected = sha256_hex(b"a different stream");
    let output = run_worker(
        &["--internal-archive-unpack"],
        &[
            ("NEHA_XFER_DIR", xfer.path().to_str().unwrap()),
            ("NEHA_XFER_WORKSPACE", workspace.path().to_str().unwrap()),
            ("NEHA_XFER_SHA256", expected.as_str()),
        ],
    )
    .await;
    assert!(!output.status.success(), "a mismatched digest was accepted");
    assert!(
        std::fs::read_dir(workspace.path())
            .unwrap()
            .next()
            .is_none(),
        "a mismatched restore left files behind"
    );
    let text = output_text(&output);
    assert!(
        !text.contains("mismatch-secret") && !text.contains("http://"),
        "digest mismatch leaked transfer credentials: {text}"
    );
}

#[tokio::test]
async fn packing_refuses_sparse_files_and_reports_the_size_limit_with_exit_75() {
    let put = Stub::start(|_| Reply::ok(Vec::new())).await;
    let logs = tempfile::tempdir().unwrap();
    let termination_log = logs.path().join("termination-log");

    // A sparse file must fail instead of being silently filled with zeros.
    let sparse_workspace = tempfile::tempdir().unwrap();
    write_file(sparse_workspace.path(), "normal.txt", b"normal", 0o644);
    let sparse_path = sparse_workspace.path().join("sparse.bin");
    let sparse_file = std::fs::File::create(&sparse_path).unwrap();
    sparse_file.set_len(16 * 1024 * 1024).unwrap();
    drop(sparse_file);
    let sparse_xfer = tempfile::tempdir().unwrap();
    write_transfer(
        sparse_xfer.path(),
        &format!("{}/bucket/sparse?X-Amz-Signature=sparse-secret", put.url),
        &json!({"authorization": "AWS4-HMAC-SHA256 sparse-secret"}),
    );
    let output = run_worker(
        &["--internal-archive-pack"],
        &[
            ("NEHA_XFER_DIR", sparse_xfer.path().to_str().unwrap()),
            (
                "NEHA_XFER_TERMINATION_LOG",
                termination_log.to_str().unwrap(),
            ),
            (
                "NEHA_XFER_WORKSPACE",
                sparse_workspace.path().to_str().unwrap(),
            ),
        ],
    )
    .await;
    assert!(!output.status.success(), "a sparse file was packed");
    assert_eq!(
        output.status.code(),
        Some(1),
        "a sparse file uses the ordinary failure status: {}",
        output_text(&output)
    );
    let text = output_text(&output);
    assert!(text.contains("archive_sparse_unsupported"), "{text}");
    assert!(
        put.requests().is_empty(),
        "the sparse pack must not open a connection"
    );
    assert!(!termination_log.exists());
    assert_eq!(
        std::fs::metadata(&sparse_path).unwrap().len(),
        16 * 1024 * 1024
    );
    assert_eq!(
        std::fs::read(sparse_workspace.path().join("normal.txt")).unwrap(),
        b"normal"
    );

    // A tiny test-only limit drives the real binary to the archive_too_large status.
    let limited_workspace = tempfile::tempdir().unwrap();
    let bytes = incompressible_bytes(4096);
    write_file(limited_workspace.path(), "blob.bin", &bytes, 0o644);
    let limit_xfer = tempfile::tempdir().unwrap();
    write_transfer(
        limit_xfer.path(),
        &format!("{}/bucket/limited?X-Amz-Signature=limit-secret", put.url),
        &json!({"authorization": "AWS4-HMAC-SHA256 limit-secret"}),
    );
    let output = run_worker(
        &["--internal-archive-pack"],
        &[
            ("NEHA_XFER_DIR", limit_xfer.path().to_str().unwrap()),
            (
                "NEHA_XFER_TERMINATION_LOG",
                termination_log.to_str().unwrap(),
            ),
            (
                "NEHA_XFER_WORKSPACE",
                limited_workspace.path().to_str().unwrap(),
            ),
            ("NEHA_XFER_MAX_BYTES", "64"),
        ],
    )
    .await;
    assert_eq!(
        output.status.code(),
        Some(75),
        "expected the archive_too_large status: {}",
        output_text(&output)
    );
    let text = output_text(&output);
    assert!(text.contains("archive_too_large"), "{text}");
    assert!(
        put.requests().is_empty(),
        "the size limit must stop before any upload"
    );
    assert!(!termination_log.exists());
    assert_eq!(
        std::fs::read(limited_workspace.path().join("blob.bin")).unwrap(),
        bytes
    );
}

#[tokio::test]
async fn the_internal_archive_flags_require_the_worker_binary_name() {
    let source = tempfile::tempdir().unwrap();
    write_file(source.path(), "note.txt", b"hello", 0o644);
    let put = Stub::start(|_| Reply::ok(Vec::new())).await;
    let xfer = tempfile::tempdir().unwrap();
    let logs = tempfile::tempdir().unwrap();
    let termination_log = logs.path().join("termination-log");
    let environment = [
        ("NEHA_XFER_DIR", xfer.path().to_str().unwrap()),
        (
            "NEHA_XFER_TERMINATION_LOG",
            termination_log.to_str().unwrap(),
        ),
        ("NEHA_XFER_WORKSPACE", source.path().to_str().unwrap()),
    ];

    // The image's `neha` link is a Bot CLI; the internal flag is unknown there.
    let (_alias_directory, alias) = aliased("neha");
    for flag in ["--internal-archive-pack", "--internal-archive-unpack"] {
        let output = run_binary(&alias, &[flag], &environment).await;
        assert!(!output.status.success(), "the neha link accepted {flag}");
        assert!(
            output_text(&output).contains("unknown command"),
            "{}",
            output_text(&output)
        );
    }
    assert!(put.requests().is_empty());
    assert!(!termination_log.exists());

    // The Worker binary accepts the flag only as its sole argument.
    let output = run_worker(&["--internal-archive-pack", "extra"], &environment).await;
    assert!(!output.status.success());
    assert!(
        output_text(&output).contains("takes no arguments"),
        "{}",
        output_text(&output)
    );
    assert!(put.requests().is_empty());

    // Unpack checks NEHA_XFER_SHA256 before it fetches anything.
    let get = Stub::start(|_| Reply::ok(Vec::new())).await;
    write_transfer(
        xfer.path(),
        &format!(
            "{}/bucket/object?X-Amz-Signature=missing-sha-secret",
            get.url
        ),
        &json!({}),
    );
    let output = run_worker(
        &["--internal-archive-unpack"],
        &[
            ("NEHA_XFER_DIR", xfer.path().to_str().unwrap()),
            ("NEHA_XFER_WORKSPACE", source.path().to_str().unwrap()),
        ],
    )
    .await;
    assert!(!output.status.success());
    assert!(
        get.requests().is_empty(),
        "unpack fetched before checking NEHA_XFER_SHA256"
    );
    assert!(
        output_text(&output).contains("NEHA_XFER_SHA256"),
        "{}",
        output_text(&output)
    );

    let output = run_worker(
        &["--internal-archive-unpack"],
        &[
            ("NEHA_XFER_DIR", xfer.path().to_str().unwrap()),
            ("NEHA_XFER_WORKSPACE", source.path().to_str().unwrap()),
            ("NEHA_XFER_SHA256", "not-a-sha"),
        ],
    )
    .await;
    assert!(!output.status.success());
    assert!(get.requests().is_empty());
    assert!(
        output_text(&output).contains("NEHA_XFER_SHA256"),
        "{}",
        output_text(&output)
    );
}
