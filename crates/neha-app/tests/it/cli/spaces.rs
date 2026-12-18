//! The Space summary and the Space invitation link through the built CLI.

use super::*;

#[tokio::test(flavor = "multi_thread")]
async fn space_info_prints_the_selected_space_as_text_and_json() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (_server, url, invite) = serve(&home);
    let invite = invite.expect("a fresh Space prints an invitation");
    run(&home, &credential, &["join", &invite, "--name", "Ada"]);
    let origin = canonical_local_origin(&home, &url);

    let text = run(&home, &credential, &["space", "info"]);
    let lines: Vec<&str> = text.lines().collect();
    assert_eq!(lines[0], "Space: Ada");
    assert_eq!(lines[1], format!("Origin: {origin}"));
    assert_eq!(lines[2], "Computers:");
    assert!(
        lines[3] == "  Hosted: yes" || lines[3] == "  Hosted: no",
        "the Hosted row is a plain yes or no: {}",
        lines[3]
    );
    assert_eq!(lines[4], "  Local: yes");
    assert_eq!(
        lines[5], "  SSH: yes",
        "a Local deployment without a proxy reaches SSH hosts"
    );
    assert_eq!(lines.len(), 6, "{text}");

    let answer: serde_json::Value =
        serde_json::from_str(&run(&home, &credential, &["space", "info", "--json"]))
            .expect("--json prints one JSON object");
    assert_eq!(answer["name"], json!("Ada"));
    assert_eq!(answer["origin"], json!(origin));
    assert!(answer["computers"]["hosted"].is_boolean());
    assert_eq!(answer["computers"]["local"], json!(true));
    assert_eq!(answer["computers"]["ssh"]["available"], json!(true));
    assert_eq!(
        answer["computers"]["ssh"]["public_hosts_only"],
        json!(false)
    );
    assert_eq!(answer["computers"]["ssh"]["refusal_reason"], json!(null));
}

#[tokio::test(flavor = "multi_thread")]
async fn space_invite_prints_its_link_once_and_lands_on_a_managed_board() {
    let directory = tempfile::tempdir().unwrap();
    let home = directory.path().join("home");
    let credential = directory.path().join("session").join("credential.json");
    let (_server, _url, setup) = serve(&home);
    let setup = setup.expect("a fresh Space prints its invitation");
    run(&home, &credential, &["join", &setup, "--name", "Ada"]);

    // A labelled link prints once and `neha invitation list` shows it.
    let created = run(
        &home,
        &credential,
        &["space", "invite", "--label", "Grace", "--max-uses", "3"],
    );
    let link = field(&created, "Invitation: ");
    assert!(link.contains("/space-invite#"), "{created}");
    assert!(
        created.contains("up to 3 Accounts as a Member and is shown only once."),
        "{created}"
    );
    assert_eq!(created.matches("/space-invite#").count(), 1, "{created}");
    let listed = run(&home, &credential, &["invitation", "list"]);
    let row = listed
        .lines()
        .find(|line| line.contains("Grace"))
        .unwrap_or_else(|| panic!("the link is listed:\n{listed}"));
    assert!(row.contains("link") && row.contains("pending"), "{row}");

    // A landing names a Board the caller manages; the Space answers with a link.
    let board = first_word(&field(
        &run(&home, &credential, &["board", "create", "--name", "Plan"]),
        "Created Board ",
    ))
    .trim_end_matches('.')
    .to_owned();
    let created = run(&home, &credential, &["space", "invite", "--board", &board]);
    assert!(
        field(&created, "Invitation: ").contains("/space-invite#"),
        "{created}"
    );
    assert!(
        created.contains("lands on that Board and is shown only once."),
        "{created}"
    );

    // A Board outside this Space is refused without a link on stdout.
    let refused = cli(
        &home,
        &credential,
        &[
            "space",
            "invite",
            "--board",
            "01890a5d-ac96-774b-bcce-b302099a80ff",
        ],
    );
    assert!(!refused.status.success(), "{refused:?}");
    assert!(refused.stdout.is_empty(), "{refused:?}");
    let stderr = String::from_utf8_lossy(&refused.stderr);
    assert!(
        stderr.contains("names nothing you can read here"),
        "{stderr}"
    );
    assert!(
        stderr.contains("the deployment refused (not_found)"),
        "{stderr}"
    );
    assert!(!stderr.contains("space-invite#"), "{stderr}");

    // Both landings, and a cap outside 1 to 10, never reach the Space.
    let mut argv = vec!["space", "invite", "--board", &board, "--group", &board];
    let both = cli(&home, &credential, &argv);
    assert!(!both.status.success());
    assert!(
        String::from_utf8_lossy(&both.stderr).contains("cannot be used with"),
        "{both:?}"
    );
    argv.truncate(2);
    argv.extend(["--max-uses", "11"]);
    let capped = cli(&home, &credential, &argv);
    assert!(!capped.status.success());
    assert!(
        String::from_utf8_lossy(&capped.stderr).contains("1..=10"),
        "{capped:?}"
    );
}
