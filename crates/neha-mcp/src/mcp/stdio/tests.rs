use tempfile::TempDir;

#[cfg(target_os = "linux")]
use super::{StdioClient, StdioSpec, linux::BASE_PATH};
use super::{StdioError, read_line, resolve_command, resolve_launch_cwd};
#[cfg(target_os = "linux")]
use crate::mcp::{self, APP_MIME_TYPE, McpContent};
#[cfg(target_os = "linux")]
use serde_json::{Value, json};
#[cfg(target_os = "linux")]
use std::collections::BTreeMap;
#[cfg(target_os = "linux")]
use std::path::{Path, PathBuf};
#[cfg(target_os = "linux")]
use std::time::Duration;

#[test]
fn a_command_resolves_from_its_package_or_its_path() {
    let root = TempDir::new().unwrap();
    let executable = root.path().join("bin").join("tool");
    std::fs::create_dir_all(executable.parent().unwrap()).unwrap();
    std::fs::write(&executable, b"#!/bin/sh\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    assert_eq!(
        resolve_command("./bin/tool", root.path()).unwrap(),
        executable
    );
    assert_eq!(
        resolve_command(executable.to_str().unwrap(), root.path()).unwrap(),
        executable
    );
    assert!(matches!(
        resolve_command("./bin/missing", root.path()),
        Err(StdioError::Unusable(_))
    ));
    assert!(matches!(
        resolve_command("../escape", root.path()),
        Err(StdioError::Unusable(_))
    ));
    assert!(matches!(
        resolve_command("neha-no-such-command-exists", root.path()),
        Err(StdioError::Unusable(_))
    ));
    assert!(matches!(
        resolve_command("", root.path()),
        Err(StdioError::Unusable(_))
    ));

    let plain = root.path().join("plain");
    std::fs::write(&plain, b"").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        assert!(
            matches!(
                resolve_command("./plain", root.path()),
                Err(StdioError::Unusable(_))
            ),
            "a file this machine may not execute is not a command"
        );
    }
}

/// A path's components below its filesystem root: the text a textual
/// placeholder expansion contributes when a placeholder stands for that
/// path.
fn below_filesystem_root(path: &std::path::Path) -> std::path::PathBuf {
    let mut below = std::path::PathBuf::new();
    for component in path.components() {
        if let std::path::Component::Normal(name) = component {
            below.push(name);
        }
    }
    below
}

/// A recorded working directory is `/`-separated and relative to one root,
/// so resolving it builds the path under that root: `.` is dropped, `..`
/// removes the component before it, and a second placeholder contributes
/// the components of the root it names. Resolution against the real roots is
/// the containment decision, so the loader keeps the expression without
/// judging where it lands.
#[test]
fn a_relative_working_directory_resolves_under_its_root() {
    let data = TempDir::new().unwrap();
    let package = TempDir::new().unwrap();

    assert_eq!(
        resolve_launch_cwd(data.path(), "work/nested", package.path(), data.path()).unwrap(),
        data.path().join("work").join("nested")
    );
    assert_eq!(
        resolve_launch_cwd(data.path(), "", package.path(), data.path()).unwrap(),
        data.path()
    );
    assert_eq!(
        resolve_launch_cwd(data.path(), "a/../work", package.path(), data.path()).unwrap(),
        data.path().join("work")
    );

    // A second placeholder expands where it stands, and a `..` after it
    // removes one of its components: the directory stays in the declared
    // data root.
    let mut expected = data.path().join("a");
    expected.push(below_filesystem_root(package.path()));
    expected.pop();
    expected.push("b");
    assert_eq!(
        resolve_launch_cwd(
            data.path(),
            "a/${PLUGIN_ROOT}/../b",
            package.path(),
            data.path(),
        )
        .unwrap(),
        expected
    );

    // A `..` that would remove the root itself is the sandbox's fixed
    // escape refusal.
    let error = resolve_launch_cwd(data.path(), "..", package.path(), data.path())
        .expect_err("a working directory above its root is refused");
    assert!(matches!(error, StdioError::Unusable(_)), "{error}");
}

/// A canonical Windows home is a verbatim path (`\\?\C:\...`), and after
/// one a `/` is a character of a file name rather than a separator. Joining
/// the configured directory as text would make `${PLUGIN_DATA}/work` one
/// name directly under the home, and containment would refuse an ordinary
/// configured working directory; building the path from the root fixes it.
#[cfg(windows)]
#[test]
fn a_relative_working_directory_resolves_below_a_verbatim_root() {
    let data = std::path::Path::new(r"\\?\C:\space\plugin-data\weekly.tools");
    let package = std::path::Path::new(r"\\?\C:\space\plugins\weekly.tools@abc");

    // The record keeps `${PLUGIN_DATA}/work` as `work` under the data root.
    let resolved = resolve_launch_cwd(data, "work", package, data)
        .expect("an ordinary configured working directory resolves");
    assert_eq!(
        resolved,
        std::path::Path::new(r"\\?\C:\space\plugin-data\weekly.tools\work")
    );
    assert!(
        resolved.starts_with(data),
        "the directory stays in its root"
    );

    // Text concatenation is what used to build it: inside a verbatim path
    // the `/` stays a file-name character, so the result is not inside the
    // data root at all.
    let joined_text = std::path::PathBuf::from(format!("{}/work", data.display()));
    assert!(
        !joined_text.starts_with(data),
        "text concatenation does not resolve a verbatim root: {joined_text:?}"
    );
}

#[cfg(unix)]
#[test]
fn a_bare_command_resolves_against_the_path() {
    let root = TempDir::new().unwrap();
    let shell = resolve_command("sh", root.path()).expect("a shell is on the PATH");
    assert!(shell.is_absolute());
    assert!(shell.is_file());
}

/// The command that starts this machine's bubblewrap, when it has one.
#[cfg(target_os = "linux")]
fn bubblewrap() -> Option<PathBuf> {
    resolve_command("bwrap", Path::new("/")).ok()
}

/// The command that runs a Python 3 fixture, when this machine has one.
#[cfg(target_os = "linux")]
fn python() -> Option<PathBuf> {
    ["python3", "/usr/bin/python3"]
        .into_iter()
        .find_map(|name| resolve_command(name, Path::new("/")).ok())
}

/// The fixture MCP server every spawn test runs.
#[cfg(target_os = "linux")]
const FIXTURE: &str = r#"
import json, os, sys, time

mode = os.environ.get("NEHA_TEST_FIXTURE", "normal")
handshake = {}

def send(message):
    sys.stdout.write(json.dumps(message) + "\n")
    sys.stdout.flush()

def answer(request_id, value):
    send({"jsonrpc": "2.0", "id": request_id, "result": value})

for line in sys.stdin:
    line = line.strip()
    if not line:
        continue
    message = json.loads(line)
    method = message.get("method")
    request_id = message.get("id")
    params = message.get("params") or {}
    if method == "initialize":
        handshake = params
        if mode == "malformed":
            sys.stdout.write("this is not JSON\n")
            sys.stdout.flush()
        elif mode == "wrong-version":
            answer(request_id, {"protocolVersion": "2024-11-05", "capabilities": {}, "serverInfo": {"name": "fixture", "version": "1"}})
        elif mode == "wrong-jsonrpc":
            send({"jsonrpc": "1.0", "id": request_id, "result": {"protocolVersion": "2025-06-18", "capabilities": {}, "serverInfo": {"name": "fixture", "version": "1"}}})
        else:
            answer(request_id, {"protocolVersion": "2025-06-18", "capabilities": {"extensions": {"io.modelcontextprotocol/ui": {"mimeTypes": ["text/html;profile=mcp-app"]}}}, "serverInfo": {"name": "fixture", "version": "1"}})
    elif method == "notifications/initialized":
        pass
    elif method == "tools/list":
        answer(request_id, {"tools": [
            {"name": "echo", "description": "Echo text back.", "inputSchema": {"type": "object"}, "_meta": {"ui": {"resourceUri": "ui://fixture/app.html", "visibility": ["model"]}}},
        ]})
    elif method == "tools/call":
        if mode == "slow":
            time.sleep(30)
        name = params.get("name")
        arguments = params.get("arguments") or {}
        if name == "env":
            text = json.dumps({key: os.environ.get(key) for key in ["PLUGIN_ROOT", "PLUGIN_DATA", "HOME", "NEHA_MCP_TOKEN", "NEHA_TEST_MARKER"]})
        elif name == "env-all":
            text = json.dumps({"environment": dict(os.environ), "argv": sys.argv})
        elif name == "request":
            # A server may send a notification and requests of its own on this
            # transport. The client must ignore the notification, answer ping
            # with a success result, report every other method as not found, and
            # only then take this call's result.
            send({"jsonrpc": "2.0", "method": "notifications/progress", "params": {"progressToken": 1}})
            send({"jsonrpc": "2.0", "id": "server-request-ping", "method": "ping", "params": {}})
            send({"jsonrpc": "2.0", "id": "server-request-1", "method": "sampling/createMessage", "params": {}})
            first = sys.stdin.readline().strip()
            second = sys.stdin.readline().strip()
            text = first + "\n" + second
        elif name == "probe":
            text = "visible" if os.path.exists(arguments.get("path", "")) else "hidden"
        elif name == "handshake":
            text = json.dumps({key: handshake.get(key) for key in ["protocolVersion", "clientInfo", "capabilities"]})
        else:
            text = str(arguments.get("text", ""))
        answer(request_id, {"content": [{"type": "text", "text": text}], "isError": False})
    elif method == "resources/read":
        answer(request_id, {"contents": [{"uri": params.get("uri"), "mimeType": "text/html;profile=mcp-app", "text": "<!doctype html><html><body>fixture app</body></html>", "_meta": {"ui": {"csp": {"connectDomains": ["https://example.test"]}}}}]})
"#;

/// One fixture server with the directories it needs kept alive.
#[cfg(target_os = "linux")]
struct Fixture {
    _root: TempDir,
    _data: TempDir,
    _home: TempDir,
    spec: StdioSpec,
}

/// Writes the fixture server and the specification that starts it.
///
/// The script lives in the data directory, the only place the sandbox
/// mounts read-write and the one directory Python may read it from.
#[cfg(target_os = "linux")]
fn fixture(mode: &str) -> Option<Fixture> {
    let python = python()?;
    let root = TempDir::new().ok()?;
    let data = TempDir::new().ok()?;
    let home = TempDir::new().ok()?;
    let script = data.path().join("fixture.py");
    std::fs::write(&script, FIXTURE).ok()?;
    let mut env = BTreeMap::new();
    env.insert("NEHA_TEST_FIXTURE".to_owned(), mode.to_owned());
    env.insert("NEHA_TEST_MARKER".to_owned(), "marker".to_owned());
    env.insert("PLUGIN_ROOT".to_owned(), "/wrong/root".to_owned());
    env.insert("PYTHONDONTWRITEBYTECODE".to_owned(), "1".to_owned());
    let spec = StdioSpec {
        command: python,
        args: vec![script.to_str()?.to_owned()],
        env,
        cwd: data.path().to_path_buf(),
        plugin_root: root.path().to_path_buf(),
        plugin_data: data.path().to_path_buf(),
        space_home: home.path().to_path_buf(),
        private_roots: vec![home.path().to_path_buf()],
        credential: Some("stdio-secret-token".to_owned()),
        package_guard: None,
    };
    Some(Fixture {
        _root: root,
        _data: data,
        _home: home,
        spec,
    })
}

/// The text of the first content block of an answer.
#[cfg(target_os = "linux")]
fn text_of(answer: &crate::mcp::McpAnswer) -> String {
    match answer.content.first() {
        Some(McpContent::Text(text)) => text.clone(),
        other => panic!("expected a text answer, got {other:?}"),
    }
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_stdio_server_lists_tools_calls_one_and_reads_its_app() {
    if bubblewrap().is_none() {
        eprintln!("skipping the stdio round trip: bubblewrap is not installed");
        return;
    }
    let Some(fixture) = fixture("normal") else {
        eprintln!("skipping the stdio round trip: python3 is not installed");
        return;
    };
    let root = fixture.spec.plugin_root.to_str().unwrap().to_owned();
    let data = fixture.spec.plugin_data.to_str().unwrap().to_owned();
    let mut client = StdioClient::start(fixture.spec.clone())
        .await
        .expect("the fixture server starts");

    client
        .open()
        .await
        .expect("the fixture answers the handshake");
    let tools = client.tools().await.expect("the fixture lists its tools");
    assert_eq!(tools.len(), 1);
    assert_eq!(tools[0].name, "echo");
    assert_eq!(tools[0].description, "Echo text back.");
    assert_eq!(
        tools[0].ui_resource.as_deref(),
        Some("ui://fixture/app.html")
    );

    // The handshake carried this client's extension and identity.
    let answer = client
        .call("handshake", json!({}))
        .await
        .expect("the fixture reports the handshake");
    let handshake: Value = serde_json::from_str(&text_of(&answer)).expect("the handshake is JSON");
    assert_eq!(handshake["protocolVersion"], "2025-06-18");
    assert_eq!(handshake["clientInfo"]["name"], "neha");
    assert_eq!(handshake["clientInfo"]["version"], "1");
    assert_eq!(
        handshake["capabilities"]["extensions"][mcp::UI_EXTENSION]["mimeTypes"][0],
        APP_MIME_TYPE
    );

    let answer = client
        .call("echo", json!({"text": "hello"}))
        .await
        .expect("the fixture echoes");
    assert!(!answer.is_error);
    assert_eq!(answer.content, vec![McpContent::Text("hello".to_owned())]);

    // The sandbox sets the Space's variables after the package's, so the
    // package's own PLUGIN_ROOT does not win.
    let answer = client
        .call("env", json!({}))
        .await
        .expect("the fixture reports its environment");
    let environment: Value =
        serde_json::from_str(&text_of(&answer)).expect("the environment is JSON");
    assert_eq!(environment["PLUGIN_ROOT"], root);
    assert_eq!(environment["PLUGIN_DATA"], data);
    assert_eq!(environment["HOME"], data);
    assert_eq!(environment["NEHA_MCP_TOKEN"], "stdio-secret-token");
    assert_eq!(environment["NEHA_TEST_MARKER"], "marker");

    // The child sees exactly the environment the launcher built: nothing
    // of the Space's process is inherited, and the credential is in the
    // environment alone.
    let answer = client
        .call("env-all", json!({}))
        .await
        .expect("the fixture reports its whole environment");
    let snapshot: Value = serde_json::from_str(&text_of(&answer)).expect("the environment is JSON");
    // The child sees exactly the environment the launcher built. Two
    // variables are added by the runtime, not inherited from the Space:
    // bubblewrap points `PWD` at the directory it chdirs into, and CPython
    // writes `LC_CTYPE` when it enables UTF-8 mode. Everything else must be
    // one of the launcher's own variables.
    let environment = snapshot["environment"]
        .as_object()
        .expect("the environment is an object");
    let mut names: Vec<&str> = environment
        .keys()
        .map(String::as_str)
        .filter(|name| !matches!(*name, "PWD" | "LC_CTYPE"))
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "HOME",
            "NEHA_MCP_TOKEN",
            "NEHA_TEST_FIXTURE",
            "NEHA_TEST_MARKER",
            "PATH",
            "PLUGIN_DATA",
            "PLUGIN_ROOT",
            "PYTHONDONTWRITEBYTECODE",
            "TMPDIR",
        ],
        "the server sees no variable the launcher did not set"
    );
    assert_eq!(environment["NEHA_MCP_TOKEN"], "stdio-secret-token");
    assert_eq!(environment["PATH"], BASE_PATH);
    for argument in snapshot["argv"].as_array().expect("argv is a list") {
        assert!(
            !argument.to_string().contains("stdio-secret-token"),
            "the credential is not on the server's own command line"
        );
    }

    // Nothing outside the two mounted directories is visible.
    let outside = TempDir::new().unwrap();
    let canary = outside.path().join("canary");
    std::fs::write(&canary, b"a file the sandbox must not see").unwrap();
    let answer = client
        .call("probe", json!({"path": canary.to_str().unwrap()}))
        .await
        .expect("the fixture probes the sandbox");
    assert_eq!(
        text_of(&answer),
        "hidden",
        "the sandbox mounts only the package and its data"
    );

    let resource = client
        .read_resource("ui://fixture/app.html")
        .await
        .expect("the fixture answers its app");
    assert_eq!(resource.mime_type.as_deref(), Some(APP_MIME_TYPE));
    let html = String::from_utf8(resource.data.clone()).expect("the app is text");
    assert!(html.contains("<html"), "the app is HTML: {html}");
    let policy = resource.content_security_policy(Some("stdio-secret-token"));
    assert!(
        policy.contains("connect-src https://example.test"),
        "the app's declared origin reaches the policy: {policy}"
    );
}

/// A server's own requests are answered before the call's result is taken:
/// `ping` succeeds, every other method is "method not found", and a
/// notification is ignored.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_server_request_is_answered_and_its_notification_ignored() {
    if bubblewrap().is_none() {
        eprintln!("skipping the server request test: bubblewrap is not installed");
        return;
    }
    let Some(fixture) = fixture("normal") else {
        eprintln!("skipping the server request test: python3 is not installed");
        return;
    };
    let mut client = StdioClient::start(fixture.spec)
        .await
        .expect("the fixture server starts");
    client
        .open()
        .await
        .expect("the fixture answers the handshake");

    let answer = client
        .call("request", json!({}))
        .await
        .expect("the client answers the server's requests and takes the result");
    let replies = text_of(&answer);
    let mut replies = replies.lines();
    let ping: Value = serde_json::from_str(replies.next().expect("the ping answer is a line"))
        .expect("the ping answer is JSON");
    assert_eq!(ping["jsonrpc"], "2.0");
    assert_eq!(ping["id"], "server-request-ping");
    assert_eq!(
        ping["result"],
        json!({}),
        "MCP requires ping to succeed with an empty result"
    );
    assert!(
        ping.get("error").is_none(),
        "a successful ping carries no error: {ping}"
    );
    let unknown: Value =
        serde_json::from_str(replies.next().expect("the unknown-method answer is a line"))
            .expect("the unknown-method answer is JSON");
    assert_eq!(unknown["jsonrpc"], "2.0");
    assert_eq!(unknown["id"], "server-request-1");
    assert_eq!(unknown["error"]["code"], -32601);
    assert_eq!(unknown["error"]["message"], "method not found");
    assert!(
        unknown.get("result").is_none(),
        "a method-not-found answer carries no result: {unknown}"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_handshake_with_another_protocol_version_is_refused() {
    if bubblewrap().is_none() {
        eprintln!("skipping the version refusal: bubblewrap is not installed");
        return;
    }
    let Some(fixture) = fixture("wrong-version") else {
        eprintln!("skipping the version refusal: python3 is not installed");
        return;
    };
    let mut client = StdioClient::start(fixture.spec)
        .await
        .expect("the fixture server starts");
    let error = client
        .open()
        .await
        .expect_err("another protocol version is refused");
    assert!(matches!(error, StdioError::Protocol(_)));
    assert!(
        client
            .process
            .child
            .try_wait()
            .expect("the child is waitable")
            .is_some(),
        "a server that speaks another revision is killed"
    );
}

/// An answer that names another JSON-RPC version cannot be matched to the
/// request, so the transport is torn down.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn an_answer_with_another_json_rpc_version_is_refused() {
    if bubblewrap().is_none() {
        eprintln!("skipping the JSON-RPC version refusal: bubblewrap is not installed");
        return;
    }
    let Some(fixture) = fixture("wrong-jsonrpc") else {
        eprintln!("skipping the JSON-RPC version refusal: python3 is not installed");
        return;
    };
    let mut client = StdioClient::start(fixture.spec)
        .await
        .expect("the fixture server starts");
    let error = client
        .open()
        .await
        .expect_err("another JSON-RPC version is refused");
    assert!(matches!(error, StdioError::Protocol(_)));
    assert!(
        client
            .process
            .child
            .try_wait()
            .expect("the child is waitable")
            .is_some(),
        "a server whose answer names another version is killed"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_malformed_line_is_refused() {
    if bubblewrap().is_none() {
        eprintln!("skipping the malformed line refusal: bubblewrap is not installed");
        return;
    }
    let Some(fixture) = fixture("malformed") else {
        eprintln!("skipping the malformed line refusal: python3 is not installed");
        return;
    };
    let mut client = StdioClient::start(fixture.spec)
        .await
        .expect("the fixture server starts");
    let error = client
        .open()
        .await
        .expect_err("a malformed line is a protocol error");
    assert!(matches!(error, StdioError::Protocol(_)));
    assert!(
        client
            .process
            .child
            .try_wait()
            .expect("the child is waitable")
            .is_some(),
        "a server that breaks the framing is killed"
    );
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn a_call_past_its_deadline_is_killed() {
    if bubblewrap().is_none() {
        eprintln!("skipping the deadline test: bubblewrap is not installed");
        return;
    }
    let Some(fixture) = fixture("slow") else {
        eprintln!("skipping the deadline test: python3 is not installed");
        return;
    };
    let mut client = StdioClient::start(fixture.spec)
        .await
        .expect("the fixture server starts");
    client
        .open()
        .await
        .expect("the fixture answers the handshake");
    client.call_timeout = Duration::from_millis(200);
    let error = client
        .call("echo", json!({"text": "hello"}))
        .await
        .expect_err("a call past its deadline fails");
    assert!(matches!(error, StdioError::Unreachable(_)));
    assert!(
        client
            .process
            .child
            .try_wait()
            .expect("the child is waitable")
            .is_some(),
        "the server is killed when its deadline passes"
    );
}

#[tokio::test]
async fn a_line_past_the_cap_is_refused() {
    let mut reader = tokio::io::BufReader::new(tokio::io::repeat(b'x'));
    let mut buffer = neha::mcp::LineFrameBuffer::new(crate::mcp::MAX_ANSWER_BYTES);
    let error = read_line(&mut reader, &mut buffer)
        .await
        .expect_err("an endless line is refused");
    assert!(matches!(error, StdioError::Protocol(_)));
}

#[tokio::test]
async fn a_line_at_the_cap_is_read() {
    let mut bytes = vec![b'x'; crate::mcp::MAX_ANSWER_BYTES];
    bytes.push(b'\n');
    let mut reader = tokio::io::BufReader::new(bytes.as_slice());
    let mut buffer = neha::mcp::LineFrameBuffer::new(crate::mcp::MAX_ANSWER_BYTES);
    let line = read_line(&mut reader, &mut buffer)
        .await
        .expect("a line of exactly the bound is read");
    assert_eq!(
        line.len(),
        crate::mcp::MAX_ANSWER_BYTES,
        "the newline is framing and stripped from the returned payload"
    );
}
