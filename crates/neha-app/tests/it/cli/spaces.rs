//! The Space summary through the built CLI.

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
