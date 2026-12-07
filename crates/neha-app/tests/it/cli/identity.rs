//! Unified Control Plane sign-in, invitations, Sessions, and Space selection.

use std::io::Write as _;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use super::*;

/// Reads one `Key: ` line from Authenticator setup.
fn authenticator_code(output: &str, step_offset: u64) -> String {
    let secret = output
        .lines()
        .find_map(|line| line.strip_prefix("Key: "))
        .expect("the one-time Authenticator seed");
    let seed = data_encoding::BASE32_NOPAD
        .decode(secret.as_bytes())
        .expect("a base32 seed");
    neha_space::authenticator::code(&seed, neha_space::authenticator::unix_now() + step_offset)
}

/// Runs login with one piped input line, exercising the non-terminal prompt.
fn login_with_input(
    home: &Path,
    credential: &Path,
    arguments: &[&str],
    input: &str,
) -> std::process::Output {
    let mut child = cli_command(home, credential)
        .args(arguments)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("neha login starts");
    child
        .stdin
        .take()
        .expect("login stdin")
        .write_all(input.as_bytes())
        .expect("the prompt answer");
    child.wait_with_output().expect("neha login finishes")
}

#[test]
fn a_trace_level_never_logs_the_saved_bearer_token() {
    let directory = tempfile::tempdir().expect("directory");
    let (_server, _url) = space_with_admin(directory.path(), None);
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let saved: Value =
        serde_json::from_slice(&std::fs::read(&credential).expect("the credential file"))
            .expect("the credential is JSON");
    let token = saved["token"].as_str().expect("a Host token").to_owned();
    assert_eq!(saved["version"], json!(1));
    assert_eq!(saved["kind"], json!("host"));
    assert!(saved["space_id"].is_string(), "{saved}");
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
        let value: Value = serde_json::from_str(line).unwrap_or_else(|error| {
            panic!("a dependency wrote a non-diagnostic line: {line}: {error}")
        });
        assert!(
            value["event"].is_string(),
            "a line without an event: {value}"
        );
    }
}

#[test]
fn local_setup_invites_a_account_and_switches_roles_without_email() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let owner = directory.path().join("owner").join("credential.json");
    let member = directory.path().join("member").join("credential.json");
    let (_server, _url, setup) = serve(&home);
    let setup = setup.expect("the one-time Setup link");

    run(&home, &owner, &["join", &setup, "--name", "Owner"]);
    assert!(run(&home, &owner, &["whoami"]).contains("Account: Owner"));
    assert!(run(&home, &owner, &["whoami"]).contains("Membership: owner"));
    let created = run(
        &home,
        &owner,
        &["invitation", "create", "--for", "Teammate"],
    );
    let invitation = created
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .expect("the one-time Space invitation");
    assert!(invitation.contains("/space-invite#"), "{invitation}");
    assert!(run(&home, &owner, &["invitation", "list"]).contains("Teammate"));

    run(&home, &member, &["join", invitation, "--name", "Teammate"]);
    let who = run(&home, &member, &["whoami"]);
    assert!(who.contains("Account: Teammate"), "{who}");
    assert!(who.contains("Membership: member"), "{who}");
    let users = run(&home, &owner, &["user", "list"]);
    assert!(
        users.contains("owner") && users.contains("Owner"),
        "{users}"
    );
    assert!(
        users.contains("member") && users.contains("Teammate"),
        "{users}"
    );

    run(&home, &owner, &["user", "role", "Teammate", "admin"]);
    assert!(
        run(&home, &member, &["whoami"]).contains("Membership: admin"),
        "the role is read live from the selected Space"
    );
    assert!(run(&home, &owner, &["space", "list"]).contains("default"));
    assert!(run(&home, &owner, &["logout"]).contains("Signed out"));
    assert!(!owner.exists(), "logout removes the unified credential");
    assert!(
        run(&home, &member, &["whoami"]).contains("Account: Teammate"),
        "one Account's logout does not end another Account's Session"
    );
}

#[test]
fn totp_prompt_completes_password_login_and_logout_needs_no_space() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (_server, _url, setup) = serve(&home);
    let setup = setup.expect("the Setup link");
    let root = reqwest::Url::parse(&setup)
        .unwrap()
        .origin()
        .ascii_serialization();
    run(&home, &credential, &["join", &setup, "--name", "Owner"]);
    let started = run(&home, &credential, &["authenticator", "setup"]);
    let code = authenticator_code(&started, 0);
    run(&home, &credential, &["authenticator", "confirm", &code]);
    run(&home, &credential, &["logout"]);

    let next_code = authenticator_code(&started, 30);
    let output = login_with_input(
        &home,
        &credential,
        &["login", "--url", &root, "--name", "Owner"],
        &format!("{next_code}\n"),
    );
    assert!(
        output.status.success(),
        "TOTP login failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains(" six-digit code from the Authenticator:"),
        "{stdout}"
    );
    assert!(stdout.contains("Signed in to"), "{stdout}");
    assert!(run(&home, &credential, &["whoami"]).contains("Membership: owner"));
    run(&home, &credential, &["logout", "--all"]);
    assert!(!credential.exists());
}

#[test]
fn device_code_login_saves_a_host_session_after_approval() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let owner = directory.path().join("owner").join("credential.json");
    let terminal = directory.path().join("terminal").join("credential.json");
    let (_server, _url, setup) = serve(&home);
    let setup = setup.expect("the Setup link");
    let root = reqwest::Url::parse(&setup)
        .unwrap()
        .origin()
        .ascii_serialization();
    run(&home, &owner, &["join", &setup, "--name", "Owner"]);

    let mut child = cli_command(&home, &terminal)
        .args(["login", "--url", &root, "--device-code"])
        .env("NEHA_SESSION_NAME", "test-terminal")
        .env("HOSTNAME", "test-machine")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .expect("device login starts");
    let lines = line_reader(child.stdout.take().unwrap());
    let code = lines
        .recv_timeout(Duration::from_secs(10))
        .unwrap()
        .strip_prefix("  Code  ")
        .unwrap()
        .to_owned();
    let open = lines.recv_timeout(Duration::from_secs(10)).unwrap();
    assert!(open.starts_with("  Open  "), "{open}");
    assert!(open.contains("/device?code="), "{open}");
    let _ = lines.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        lines.recv_timeout(Duration::from_secs(10)).unwrap(),
        "  Approve the sign-in there. The code works once and expires in 15 minutes."
    );
    let _ = lines.recv_timeout(Duration::from_secs(10)).unwrap();
    assert_eq!(
        lines.recv_timeout(Duration::from_secs(10)).unwrap(),
        "Waiting for approval…"
    );
    let approved = run(&home, &owner, &["device", "approve", &code]);
    assert!(
        approved.contains("Approved a sign-in for Owner"),
        "{approved}"
    );
    let mut output = String::new();
    read_until(&lines, &mut output, "Approved — signing in…");
    read_until(
        &lines,
        &mut output,
        &format!("Signed in to {root} as Owner."),
    );
    let deadline = Instant::now() + Duration::from_secs(10);
    while child.try_wait().unwrap().is_none() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(20));
    }
    let status = child.wait().unwrap();
    assert!(status.success(), "device login failed: {output}");
    assert!(run(&home, &terminal, &["whoami"]).contains("Account: Owner"));
    let sessions = run(&home, &owner, &["session", "list"]);
    assert!(
        sessions.contains("cli (test-machine · test-terminal)"),
        "{sessions}"
    );
}

#[test]
fn a_retired_local_credential_asks_the_user_to_sign_in_again() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("credential.json");
    std::fs::create_dir_all(directory.path().join("session")).unwrap();
    std::fs::write(
        &credential,
        serde_json::to_vec(&json!({
            "url": "http://127.0.0.1:7337",
            "token": "retired-local-token",
            "account": {
                "id": neha::id::Id::new().to_string(),
                "display_name": "Owner",
                "is_admin": true,
            },
        }))
        .unwrap(),
    )
    .unwrap();
    let output = cli(&home, &credential, &["whoami"]);
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("retired local Space sign-in"), "{stderr}");
    assert!(stderr.contains("neha login --url"), "{stderr}");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_real_multi_space_deployment_selects_each_space_from_one_host_session() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("credential.json");
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);
    let root = format!("http://localhost:{port}");
    let mut child = Command::new(BIN)
        .args([
            "serve",
            "--multi-space",
            "--domain",
            "localhost",
            "--port",
            &port.to_string(),
        ])
        .env("NEHA_HOME", &home)
        .env("NEHA_DEPLOYMENT_MODE", "standalone")
        .env("NEHA_PUBLIC_URL", &root)
        .env("NEHA_BIND", "127.0.0.1")
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
        .unwrap();
    let lines = line_reader(child.stdout.take().unwrap());
    let _line = loop {
        let line = lines.recv_timeout(Duration::from_secs(10)).unwrap();
        if line.starts_with("Root domain:") {
            break line;
        }
    };
    let token = std::fs::read_to_string(home.join("host/operator-token"))
        .expect("the one-time Operator token");
    let client = reqwest::Client::new();
    let setup = client
        .post(format!("{root}/api/host/setup"))
        .header(reqwest::header::ORIGIN, &root)
        .json(&json!({
            "token": token.trim(),
            "email": "owner@example.com",
            "display_name": "Owner",
            "password": PASSWORD,
        }))
        .send()
        .await
        .unwrap();
    assert!(setup.status().is_success(), "{}", setup.status());
    drop(setup);

    let login = cli(
        &home,
        &credential,
        &["login", "--url", &root, "--name", "owner@example.com"],
    );
    assert!(
        login.status.success(),
        "{}",
        String::from_utf8_lossy(&login.stderr)
    );
    for (name, address) in [("Home", "home"), ("Work", "work")] {
        let created = cli(
            &home,
            &credential,
            &["space", "create", name, "--address", address],
        );
        assert!(
            created.status.success(),
            "{}",
            String::from_utf8_lossy(&created.stderr)
        );
    }
    let saved: Value = serde_json::from_slice(&std::fs::read(&credential).unwrap()).unwrap();
    let token = saved["token"].as_str().unwrap();
    let home_space = saved["spaces"]
        .as_array()
        .unwrap()
        .iter()
        .find(|space| space["address"] == "home")
        .unwrap();
    let entered = client
        .post(format!(
            "{root}/api/host/spaces/{}/enter",
            home_space["id"].as_str().unwrap()
        ))
        .bearer_auth(token)
        .json(&json!({}))
        .send()
        .await
        .unwrap();
    assert!(entered.status().is_success(), "enter: {}", entered.status());
    drop(entered);
    let me = client
        .get(format!("http://home.localhost:{port}/api/me"))
        .bearer_auth(token)
        .send()
        .await
        .unwrap();
    let status = me.status();
    let body = me.text().await.unwrap();
    assert!(status.is_success(), "Space bearer auth: {status} {body}");
    for address in ["home", "work"] {
        let selected = cli(&home, &credential, &["space", "use", address]);
        assert!(
            selected.status.success(),
            "{}",
            String::from_utf8_lossy(&selected.stderr)
        );
        let who = cli(&home, &credential, &["whoami"]);
        assert!(
            who.status.success(),
            "{address}: {}",
            String::from_utf8_lossy(&who.stderr)
        );
        assert!(
            String::from_utf8_lossy(&who.stdout)
                .contains(&format!("http://{address}.localhost:{port}")),
            "{}",
            String::from_utf8_lossy(&who.stdout)
        );
    }
    let saved: Value = serde_json::from_slice(&std::fs::read(&credential).unwrap()).unwrap();
    assert_eq!(saved["spaces"].as_array().unwrap().len(), 2);
    assert!(!saved["token"].as_str().unwrap().is_empty());

    let invited = cli(&home, &credential, &["operator", "invite", "--quota", "2"]);
    assert!(invited.status.success(), "{invited:?}");
    let link = String::from_utf8_lossy(&invited.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .expect("the Account invitation")
        .to_owned();
    let invitee = directory.path().join("invitee.json");
    let joined = Command::new(BIN)
        .args(["join", &link])
        .env("NEHA_CREDENTIAL", &invitee)
        .env("NEHA_EMAIL", "invitee@example.com")
        .env("NEHA_DISPLAY_NAME", "Invitee")
        .env("NEHA_PASSWORD", PASSWORD)
        .output()
        .unwrap();
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );
    let who = cli(&home, &invitee, &["whoami"]);
    assert!(who.status.success(), "{who:?}");
    assert!(String::from_utf8_lossy(&who.stdout).contains("Account: Invitee"));
    assert!(!String::from_utf8_lossy(&who.stdout).contains("Space:"));

    let space_invite = cli(
        &home,
        &credential,
        &["invitation", "create", "--for", "Hosted teammate"],
    );
    assert!(space_invite.status.success(), "{space_invite:?}");
    let link = String::from_utf8_lossy(&space_invite.stdout)
        .lines()
        .find_map(|line| line.strip_prefix("Invitation: "))
        .expect("the Space invitation")
        .to_owned();
    let teammate = directory.path().join("teammate.json");
    let joined = Command::new(BIN)
        .args(["join", &link])
        .env("NEHA_CREDENTIAL", &teammate)
        .env("NEHA_EMAIL", "teammate@example.com")
        .env("NEHA_DISPLAY_NAME", "Teammate")
        .env("NEHA_PASSWORD", PASSWORD)
        .output()
        .unwrap();
    assert!(
        joined.status.success(),
        "{}",
        String::from_utf8_lossy(&joined.stderr)
    );
    let who = cli(&home, &teammate, &["whoami"]);
    assert!(who.status.success(), "{who:?}");
    assert!(String::from_utf8_lossy(&who.stdout).contains("Account: Teammate"));
    assert!(String::from_utf8_lossy(&who.stdout).contains("Space name: Work"));
    assert!(String::from_utf8_lossy(&who.stdout).contains("Membership: member"));
    let _ = child.kill();
    let _ = child.wait();
}
