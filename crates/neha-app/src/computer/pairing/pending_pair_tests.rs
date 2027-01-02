use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

use super::{PendingPair, pairing_token_from, pending_for, pending_path_in, remove_pending};
use crate::client::is_pairing_token;

/// One distinct secret in the shape the Space issues.
fn secret(byte: u8) -> String {
    URL_SAFE_NO_PAD.encode([byte; 32])
}

#[test]
fn a_pending_pairing_is_private_and_resumed_by_the_same_exchange() {
    let directory = tempfile::tempdir().unwrap();
    let path = pending_path_in(directory.path());
    assert!(PendingPair::load_from(&path).unwrap().is_none());
    assert!(pending_path_in(directory.path()).ends_with("pending_pair.json"));

    let first = pending_for(
        &path,
        "https://neha.example.com",
        &secret(1),
        "/workspaces/a",
        "pluto",
    )
    .unwrap();
    assert_eq!(first.version, 1);
    assert_eq!(first.space_url, "https://neha.example.com");
    assert_eq!(first.token, secret(1));
    assert_eq!(first.machine, "pluto");
    assert_eq!(first.workspace, "/workspaces/a");
    assert!(!first.request_id.is_empty());
    assert!(first.request_id.len() <= 128);
    assert!(is_pairing_token(&first.credential));

    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["version"], 1);
    assert_eq!(saved["space_url"], "https://neha.example.com");
    assert_eq!(saved["token"], secret(1));
    assert_eq!(saved["request_id"], first.request_id);
    assert_eq!(saved["credential"], first.credential);
    assert_eq!(saved["machine"], "pluto");
    assert_eq!(saved["workspace"], "/workspaces/a");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(
            mode & 0o777,
            0o600,
            "the pending pairing is private to the machine user"
        );
    }

    // The same Space, token, and Workspace resume the same exchange, and
    // resuming does not rewrite the file.
    let bytes = std::fs::read(&path).unwrap();
    let resumed = pending_for(
        &path,
        "https://neha.example.com",
        &secret(1),
        "/workspaces/a",
        "pluto",
    )
    .unwrap();
    assert_eq!(resumed, first);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);

    // Another Space, token, or Workspace starts a new exchange.
    let mut current = first;
    for (space_url, token, workspace) in [
        ("https://neha.example.com", secret(2), "/workspaces/a"),
        ("https://other.example.com", secret(1), "/workspaces/a"),
        ("https://neha.example.com", secret(1), "/workspaces/b"),
    ] {
        let next = pending_for(&path, space_url, &token, workspace, "pluto").unwrap();
        assert_ne!(next.request_id, current.request_id);
        assert_ne!(next.credential, current.credential);
        assert_eq!(next.space_url, space_url);
        assert_eq!(next.token, token);
        assert_eq!(next.workspace, workspace);
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["request_id"], next.request_id);
        assert_eq!(saved["credential"], next.credential);
        current = next;
    }
}

#[test]
fn a_pending_pairing_that_cannot_be_resumed_is_replaced() {
    let directory = tempfile::tempdir().unwrap();
    let path = pending_path_in(directory.path());
    let good = PendingPair {
        version: 1,
        space_url: "https://neha.example.com".to_owned(),
        token: secret(1),
        request_id: "previous-request".to_owned(),
        credential: secret(3),
        machine: "pluto".to_owned(),
        workspace: "/workspaces/a".to_owned(),
    };
    let mutated = |field: &str, value: serde_json::Value| {
        let mut document = serde_json::to_value(&good).unwrap();
        document[field] = value;
        document.to_string()
    };
    let documents = [
        "not json at all".to_owned(),
        serde_json::json!({"version": 1}).to_string(),
        mutated("version", serde_json::json!(2)),
        mutated("credential", serde_json::json!("short")),
        mutated("token", serde_json::json!("short")),
        mutated("request_id", serde_json::json!("")),
        mutated("request_id", serde_json::json!(" previous-request ")),
        mutated("request_id", serde_json::json!("a".repeat(129))),
        mutated("space_url", serde_json::json!(" ")),
        mutated("workspace", serde_json::json!("")),
    ];
    for document in documents {
        std::fs::write(&path, &document).unwrap();
        assert!(
            PendingPair::load_from(&path).unwrap().is_none(),
            "{document}"
        );

        // Pairing replaces the unusable file instead of refusing to run.
        let pending = pending_for(
            &path,
            "https://neha.example.com",
            &secret(1),
            "/workspaces/a",
            "pluto",
        )
        .unwrap();
        assert_ne!(pending.request_id, "previous-request", "{document}");
        assert_ne!(pending.credential, secret(3), "{document}");
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["request_id"], pending.request_id);
        assert_eq!(saved["credential"], pending.credential);
    }
}

#[test]
fn a_pending_pairing_is_removed_and_a_missing_one_is_already_clean() {
    let directory = tempfile::tempdir().unwrap();
    let path = pending_path_in(directory.path());

    remove_pending(&path);
    assert!(!path.exists());

    pending_for(
        &path,
        "https://neha.example.com",
        &secret(1),
        "/workspaces/a",
        "pluto",
    )
    .unwrap();
    assert!(path.exists());
    remove_pending(&path);
    assert!(!path.exists());

    // Removing it again is not an error either.
    remove_pending(&path);
}

#[test]
fn a_pasted_pairing_token_is_trimmed_and_checked_without_echoing_it() {
    let token = secret(7);
    assert_eq!(
        pairing_token_from(&format!("  {token}  \r\n")).unwrap(),
        token
    );

    let error = pairing_token_from(" \r\n").unwrap_err().to_string();
    assert!(error.contains("empty"), "{error}");

    let pasted = "SECRET-PAIRING-TOKEN";
    let error = pairing_token_from(pasted).unwrap_err().to_string();
    assert!(error.contains("not usable"), "{error}");
    assert!(
        !error.contains(pasted),
        "the error echoed the pasted value: {error}"
    );
}
