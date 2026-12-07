//! Sign-in, sessions, invitations, diagnostics and trace privacy through the CLI.

use super::*;

/// Starts the CLI with extra environment values and returns both output readers.
fn spawn_cli_with_env(
    home: &Path,
    credential: &Path,
    arguments: &[&str],
    environment: &[(&str, &str)],
) -> (Child, mpsc::Receiver<String>, mpsc::Receiver<String>) {
    let mut command = cli_command(home, credential);
    command
        .args(arguments)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    for (name, value) in environment {
        command.env(name, value);
    }
    let mut child = command.spawn().expect("neha runs");
    let stdout = line_reader(child.stdout.take().unwrap());
    let stderr = line_reader(child.stderr.take().unwrap());

    (child, stdout, stderr)
}

/// Writes a standalone credential fixture without needing a running Space.
fn write_standalone_credential(path: &Path, url: &str, token: &str, name: &str) {
    if let Some(parent) = path.parent() {
        std::fs::create_dir_all(parent).unwrap();
    }
    std::fs::write(
        path,
        serde_json::to_vec(&serde_json::json!({
            "url": url,
            "token": token,
            "account": {
                "id": neha::id::Id::new().to_string(),
                "display_name": name,
                "is_admin": true,
            },
        }))
        .unwrap(),
    )
    .unwrap();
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

    let state = terminal.with_file_name("credential.json.deployment");
    let other = state.join("spaces/other.json");
    let host = state.join("host.json");
    std::fs::create_dir_all(other.parent().unwrap()).unwrap();
    let mut other_credential: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&admin).unwrap()).unwrap();
    other_credential["url"] = serde_json::json!("http://127.0.0.1:1");
    other_credential["account"]["display_name"] = serde_json::json!("Other");
    let other_bytes = serde_json::to_vec(&other_credential).unwrap();
    std::fs::write(&other, &other_bytes).unwrap();
    let host_bytes = serde_json::to_vec(&serde_json::json!({
        "url": url,
        "token": "keep-host-token",
        "account": {
            "id": "host-account",
            "email": "owner@example.com",
            "display_name": "Host",
            "is_operator": true,
            "space_quota": 1,
        },
    }))
    .unwrap();
    std::fs::write(&host, &host_bytes).unwrap();

    let (mut child, lines, _errors) = spawn_cli_with_env(
        &home,
        &terminal,
        &["login", "--server", &url, "--device-code"],
        &[
            ("NEHA_SESSION_NAME", "test-terminal"),
            ("HOSTNAME", "test-machine"),
        ],
    );
    let code_line = lines
        .recv_timeout(Duration::from_secs(10))
        .unwrap_or_else(|_| panic!("the CLI prints a device code: {}", child.id()));
    let code = code_line
        .strip_prefix("  Code  ")
        .unwrap_or_else(|| panic!("the code has a fixed prefix: {code_line}"))
        .to_owned();
    assert!(
        code.contains('-'),
        "the code is formatted for reading: {code}"
    );
    let open = lines.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(open, format!("  Open  {url}/device?code={code}"));
    assert_eq!(lines.recv_timeout(Duration::from_secs(10)).unwrap(), "");
    assert_eq!(
        lines.recv_timeout(Duration::from_secs(10)).unwrap(),
        "  Approve the sign-in there. The code works once and expires in 15 minutes."
    );
    assert_eq!(lines.recv_timeout(Duration::from_secs(10)).unwrap(), "");
    let waiting = lines.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(waiting, "Waiting for approval…");

    // The signed-in Admin approves the terminal from this one.
    let approved = run(&home, &admin, &["device", "approve", &code]);
    assert!(
        approved.contains("Approved a sign-in for Ada"),
        "{approved}"
    );

    let mut output = String::new();
    read_until(&lines, &mut output, "Approved — signing in…");
    read_until(&lines, &mut output, &format!("Signed in to {url} as Ada."));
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
    let key = std::fs::read_to_string(state.join("current-space")).unwrap();
    assert!(key.starts_with("standalone_"), "{key}");
    let (_, digest) = key.rsplit_once('_').expect("the key has a digest");
    assert_eq!(digest.len(), 16, "{key}");
    assert!(
        digest
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte)),
        "{key}"
    );
    let saved = state.join("spaces").join(format!("{key}.json"));
    assert!(saved.is_file(), "the sign-in saved its own Space");
    assert_eq!(
        std::fs::read_to_string(state.join("current-space")).unwrap(),
        key
    );
    assert_eq!(std::fs::read(&other).unwrap(), other_bytes);
    assert_eq!(std::fs::read(&host).unwrap(), host_bytes);
    let sessions = run(&home, &admin, &["session", "list"]);
    assert!(
        sessions.contains("cli (test-machine · test-terminal)"),
        "the Session names the machine and terminal: {sessions}"
    );
    // The device login did not replace the Admin's own credential.
    assert!(run(&home, &admin, &["whoami"]).contains("Account: Ada"));

    // Another terminal signs in to a different Space through the same legacy
    // path. The first Space remains selectable without another device code.
    let second_home = directory.path().join("second-home");
    let (_second_server, second_url, second_invite) = serve(&second_home);
    let second_invite = second_invite.expect("the second Space prints an invitation");
    run(
        &second_home,
        &terminal,
        &["join", &second_invite, "--name", "Grace"],
    );
    assert!(saved.is_file(), "the second sign-in kept the first Space");
    assert_eq!(std::fs::read(&host).unwrap(), host_bytes);
    let selected = run(&home, &terminal, &["space", "use", &url]);
    assert!(selected.contains(&url), "{selected}");
    assert!(run(&home, &terminal, &["whoami"]).contains("Account: Ada"));
    assert!(run(&home, &terminal, &["--target", &second_url, "whoami"]).contains("Account: Grace"));
    let listed = run(&home, &terminal, &["space", "list"]);
    assert!(
        listed.contains(&url) && listed.contains(&second_url),
        "{listed}"
    );

    // Selecting the unreachable Space names it and gives a local way back.
    drop(server);
    run(&home, &terminal, &["space", "use", &second_url]);
    run(&home, &terminal, &["space", "use", &url]);
    let unreachable = cli(&home, &terminal, &["whoami"]);
    assert!(!unreachable.status.success());
    let stderr = String::from_utf8_lossy(&unreachable.stderr);
    assert!(stderr.contains(&url) && stderr.contains("Ada"), "{stderr}");
    assert!(stderr.contains("neha space list"), "{stderr}");
    assert!(
        stderr.contains("neha space use <address or url>"),
        "{stderr}"
    );
    assert!(!stderr.contains("neha login"), "{stderr}");
    let socket_unreachable = cli(&home, &terminal, &["session", "list"]);
    assert!(!socket_unreachable.status.success());
    let stderr = String::from_utf8_lossy(&socket_unreachable.stderr);
    assert!(
        stderr.contains(&format!("the selected Space is {url} as Ada")),
        "a socket failure names the selected Space and recovery: {stderr}"
    );
    assert!(stderr.contains("neha space list"), "{stderr}");
    assert!(run(&home, &terminal, &["--target", &second_url, "whoami"]).contains("Account: Grace"));
}

/// Answers the Space's first requests with one JSON body each, in order.
///
/// The listener gives up rather than blocking a test whose client stopped
/// early, and the request body is read before the answer so a client that is
/// still writing never sees a reset.
fn stub_space(bodies: Vec<&'static str>) -> String {
    use std::io::{BufRead as _, BufReader, Read as _, Write as _};

    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    std::thread::spawn(move || {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(30);
        let mut remaining = bodies.into_iter();
        while std::time::Instant::now() < deadline {
            let Ok((mut stream, _)) = listener.accept() else {
                std::thread::sleep(std::time::Duration::from_millis(20));
                continue;
            };
            let Some(body) = remaining.next() else {
                break;
            };
            stream.set_nonblocking(false).unwrap();
            stream
                .set_read_timeout(Some(std::time::Duration::from_secs(5)))
                .unwrap();
            let mut reader = BufReader::new(stream.try_clone().unwrap());
            let mut length = 0usize;
            loop {
                let mut header = String::new();
                if reader.read_line(&mut header).is_err() || header == "\r\n" || header.is_empty() {
                    break;
                }
                if let Some(value) = header.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap_or(0);
                }
            }
            let mut request = vec![0_u8; length];
            let _ = reader.read_exact(&mut request);
            let response = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\n\
                 content-length: {}\r\nconnection: close\r\n\r\n{}",
                body.len(),
                body
            );
            let _ = stream.write_all(response.as_bytes());
            let _ = stream.flush();
        }
    });
    format!("http://{address}")
}

#[test]
fn a_declined_sign_in_ends_the_wait_without_a_credential() {
    let url = stub_space(vec![
        r#"{"device":"AAECAwQFBgcICQoLDA0ODw","code":"ABCD2345","expires_in":900,"interval":1}"#,
        r#"{"state":"denied"}"#,
    ]);
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("terminal").join("credential.json");

    let (mut child, _lines, errors) = spawn_cli(
        &home,
        &credential,
        &["login", "--server", &url, "--device-code"],
    );
    let deadline = Instant::now() + Duration::from_secs(20);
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
        panic!("a declined sign-in never ended");
    }
    let status = child.wait().unwrap();

    assert!(!status.success(), "a declined sign-in is a failure");
    assert!(
        !credential.exists(),
        "a declined sign-in saves no credential"
    );
    let mut said = String::new();
    while let Ok(line) = errors.try_recv() {
        said.push_str(&line);
        said.push('\n');
    }
    assert!(said.contains("declined"), "the CLI says why: {said}");
}

#[test]
fn space_list_imports_a_legacy_standalone_credential_once() {
    for selected in [None, Some("other")] {
        let directory = tempfile::tempdir().unwrap();
        let credential = directory.path().join("credential.json");
        let url = "https://legacy.example";
        write_standalone_credential(&credential, url, "legacy-token", "Legacy");
        let state = credential.with_file_name("credential.json.deployment");
        let spaces = state.join("spaces");
        std::fs::create_dir_all(&spaces).unwrap();
        if let Some(selected) = selected {
            write_standalone_credential(
                &spaces.join("other.json"),
                "https://other.example",
                "other-token",
                "Other",
            );
            std::fs::write(state.join("current-space"), selected).unwrap();
        }

        let listed = run(directory.path(), &credential, &["space", "list"]);
        assert!(listed.contains(url), "{listed}");
        let imported = std::fs::read_dir(&spaces)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| {
                std::fs::read_to_string(path)
                    .ok()
                    .and_then(|text| serde_json::from_str::<serde_json::Value>(&text).ok())
                    .is_some_and(|value| value["url"] == url && value["token"] == "legacy-token")
            })
            .expect("the legacy credential is imported");
        let key = imported.file_stem().unwrap().to_str().unwrap().to_owned();
        assert!(key.starts_with("standalone_"), "{key}");
        let expected_current = selected.unwrap_or(&key).to_owned();
        assert_eq!(
            std::fs::read_to_string(state.join("current-space")).unwrap(),
            expected_current
        );

        // A later read must not replace the saved copy with the older fallback.
        let mut saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&imported).unwrap()).unwrap();
        saved["token"] = serde_json::json!("newer-token");
        std::fs::write(&imported, serde_json::to_vec(&saved).unwrap()).unwrap();
        let legacy_before = std::fs::read(&credential).unwrap();
        run(directory.path(), &credential, &["space", "list"]);
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&imported).unwrap()).unwrap();
        assert_eq!(saved["token"], "newer-token");
        assert_eq!(std::fs::read(&credential).unwrap(), legacy_before);
        assert_eq!(
            std::fs::read_to_string(state.join("current-space")).unwrap(),
            expected_current
        );
    }
}

#[test]
fn space_list_keeps_a_saved_entry_that_already_matches_the_legacy_file() {
    let directory = tempfile::tempdir().unwrap();
    let credential = directory.path().join("credential.json");
    write_standalone_credential(&credential, "https://legacy.example", "old-token", "Legacy");
    let state = credential.with_file_name("credential.json.deployment");
    let spaces = state.join("spaces");
    std::fs::create_dir_all(&spaces).unwrap();
    write_standalone_credential(
        &spaces.join("already-saved.json"),
        "https://legacy.example",
        "newer-token",
        "Legacy",
    );
    std::fs::write(state.join("current-space"), "already-saved").unwrap();
    let legacy_before = std::fs::read(&credential).unwrap();

    run(directory.path(), &credential, &["space", "list"]);

    assert_eq!(std::fs::read_dir(&spaces).unwrap().count(), 1);
    let saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(spaces.join("already-saved.json")).unwrap()).unwrap();
    assert_eq!(saved["token"], "newer-token");
    assert_eq!(std::fs::read(&credential).unwrap(), legacy_before);
    assert_eq!(
        std::fs::read_to_string(state.join("current-space")).unwrap(),
        "already-saved"
    );
}

#[test]
fn a_save_refuses_to_replace_a_saved_credential_from_another_origin() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("credential.json");
    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let state = credential.with_file_name("credential.json.deployment");
    let key = std::fs::read_to_string(state.join("current-space")).unwrap();
    let saved_path = state.join("spaces").join(format!("{key}.json"));
    let mut saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&saved_path).unwrap()).unwrap();
    saved["url"] = serde_json::json!("https://other.example");
    saved["account"]["display_name"] = serde_json::json!("Other");
    let saved_bytes = serde_json::to_vec(&saved).unwrap();
    std::fs::write(&saved_path, &saved_bytes).unwrap();
    let legacy_before = std::fs::read(&credential).unwrap();

    let refused = cli(
        &home,
        &credential,
        &["login", "--server", &url, "--name", "Ada"],
    );
    assert!(!refused.status.success(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(stderr.contains("https://other.example"), "{stderr}");
    assert!(stderr.contains("Other"), "{stderr}");
    assert!(stderr.contains("different origin"), "{stderr}");
    assert_eq!(std::fs::read(&saved_path).unwrap(), saved_bytes);
    assert_eq!(std::fs::read(&credential).unwrap(), legacy_before);

    drop(server);
}

#[test]
fn unreachable_advice_excludes_sign_in_and_bot_requests() {
    let directory = tempfile::tempdir().unwrap();
    let credential = directory.path().join("credential.json");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    drop(listener);
    write_standalone_credential(&credential, &url, "saved-token", "Ada");
    let state = credential.with_file_name("credential.json.deployment");
    let spaces = state.join("spaces");
    std::fs::create_dir_all(&spaces).unwrap();
    std::fs::write(
        spaces.join("saved.json"),
        std::fs::read(&credential).unwrap(),
    )
    .unwrap();
    std::fs::write(state.join("current-space"), "saved").unwrap();

    let socket = cli(directory.path(), &credential, &["session", "list"]);
    assert!(!socket.status.success());
    let stderr = String::from_utf8_lossy(&socket.stderr);
    assert!(
        stderr.contains(&format!("the selected Space is {url} as Ada")),
        "{stderr}"
    );
    assert!(stderr.contains("neha space list"), "{stderr}");

    let sign_in = cli(
        directory.path(),
        &credential,
        &["login", "--server", &url, "--name", "Ada"],
    );
    assert!(!sign_in.status.success());
    let stderr = String::from_utf8_lossy(&sign_in.stderr);
    assert!(!stderr.contains("the selected Space"), "{stderr}");

    let page = directory.path().join("page.html");
    std::fs::write(&page, "<p>Bot page</p>").unwrap();
    let bot = cli_command(directory.path(), &credential)
        .args([
            "page",
            "save",
            "--file",
            page.to_str().unwrap(),
            "--title",
            "Bot",
        ])
        .env("NEHA_BOT_TOKEN", "bot-token")
        .env("NEHA_SPACE_URL", &url)
        .output()
        .unwrap();
    assert!(!bot.status.success());
    let stderr = String::from_utf8_lossy(&bot.stderr);
    assert!(!stderr.contains("the selected Space"), "{stderr}");
}

#[test]
fn targeted_logout_keeps_a_different_standalone_legacy_credential() {
    let directory = tempfile::tempdir().unwrap();
    let first_home = directory.path().join("first-home");
    let second_home = directory.path().join("second-home");
    let credential = directory.path().join("credential.json");
    let (first_server, first_url, first_invite) = serve(&first_home);
    let (second_server, second_url, second_invite) = serve(&second_home);
    run(
        &first_home,
        &credential,
        &["join", first_invite.as_deref().unwrap(), "--name", "Ada"],
    );
    run(
        &second_home,
        &credential,
        &["join", second_invite.as_deref().unwrap(), "--name", "Grace"],
    );
    let legacy_before = std::fs::read(&credential).unwrap();

    run(
        &first_home,
        &credential,
        &["--target", &first_url, "logout"],
    );

    assert_eq!(std::fs::read(&credential).unwrap(), legacy_before);
    assert!(
        run(
            &second_home,
            &credential,
            &["--target", &second_url, "whoami"]
        )
        .contains("Account: Grace")
    );
    drop(first_server);
    drop(second_server);
}

#[test]
fn login_help_names_the_credential_isolation_variable() {
    let output = Command::new(BIN)
        .args(["login", "--help"])
        .output()
        .unwrap();
    assert!(output.status.success());
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("NEHA_CREDENTIAL=<file>"),
        "{}",
        String::from_utf8_lossy(&output.stdout)
    );
}

#[test]
fn a_non_terminal_sign_in_explains_credential_isolation_on_stderr() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let xdg = directory.path().join("xdg");
    let (server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    let unused = directory.path().join("unused.json");

    let joined = cli_command(&home, &unused)
        .args(["join", &invite, "--name", "Ada"])
        .env_remove("NEHA_CREDENTIAL")
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .unwrap();
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );

    let signed_in = cli_command(&home, &unused)
        .args(["login", "--server", &url, "--name", "Ada"])
        .env_remove("NEHA_CREDENTIAL")
        .env("XDG_CONFIG_HOME", &xdg)
        .output()
        .unwrap();
    assert!(
        signed_in.status.success(),
        "{}",
        String::from_utf8_lossy(&signed_in.stderr)
    );
    let stdout = String::from_utf8_lossy(&signed_in.stdout);
    let stderr = String::from_utf8_lossy(&signed_in.stderr);
    assert!(stdout.contains("Signed in to"), "{stdout}");
    assert!(!stdout.contains("Other terminals"), "{stdout}");
    assert!(
        stderr.contains(
            "Other terminals keep their own sign-ins; run with NEHA_CREDENTIAL=<file> to isolate this one."
        ),
        "{stderr}"
    );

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
        .find_map(|line| line.strip_prefix("Space invitation: "))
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
        .find_map(|line| line.strip_prefix("Space invitation: "))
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
    assert!(created.contains("Space invitation: "), "{created}");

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
        .find_map(|line| line.strip_prefix("Space invitation: "))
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
        .find_map(|line| line.strip_prefix("Space invitation: "))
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
        .find_map(|line| line.strip_prefix("Space invitation: "))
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
