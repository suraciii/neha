//! Sign-in, sessions, invitations, diagnostics and trace privacy through the CLI.

use super::*;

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
