use std::path::PathBuf;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha_p2p::{ConnectCodeOptions, ConnectCodeV1, P2pIdentity};

use super::{
    Config, Pairings, PendingDirectPair, direct_code_from_input, direct_computer_code,
    direct_target_from_saved, peer_origin_from_code, pending_direct_for, pending_direct_path_in,
    saved_direct_target, space_key_for,
};
use crate::direct::{DirectTarget, DirectTargetExt as _, extract_connect_code};

const SPACE_NOW: u64 = 1_800_000_000;
const COMPUTER: &str = "01890a5d-ac96-774b-bcce-b302099a8057";

fn code(identity: &P2pIdentity, computer_pair: bool) -> (ConnectCodeV1, String) {
    let code = ConnectCodeV1::issue(
        identity,
        ConnectCodeOptions {
            computer_pair,
            ..ConnectCodeOptions::default()
        },
        SPACE_NOW,
    )
    .unwrap();
    let text = code.encode().unwrap();
    (code, text)
}

fn target_for(code: &ConnectCodeV1) -> DirectTarget {
    DirectTarget {
        endpoint_id: URL_SAFE_NO_PAD.encode(code.space_endpoint_id.as_bytes()),
        hints: vec!["192.0.2.7:4433".to_owned()],
        relay_url: Some("https://relay.example.com".to_owned()),
        ca_sha256: Some("ab".repeat(32)),
        qad_port: Some(7842),
        relay_token: Some("relay-token".to_owned()),
        cookie_name: Some("neha_session".to_owned()),
        space_id: None,
        space_address: None,
        space_name: None,
    }
}

#[test]
fn a_connect_code_and_mixed_link_name_the_computer_space() {
    let identity = P2pIdentity::generate();
    let (computer_code, computer_text) = code(&identity, true);
    let expected = format!(
        "https://{}.p2p.neha.invalid",
        neha_p2p::slug16_of(computer_code.space_endpoint_id)
    );
    assert_eq!(peer_origin_from_code(&computer_code), expected);
    assert_eq!(direct_computer_code(&computer_text).unwrap().1, expected);
    assert_eq!(target_for(&computer_code).peer_origin(), expected);

    // A bare code, a plain mixed link, and a percent-encoded link all
    // reduce to the one code the parser accepts.
    let encoded_fragment = computer_text.replace(':', "%3A").replace('/', "%2F");
    for raw in [
        computer_text.clone(),
        format!("  {computer_text}\r\n"),
        format!("https://space.example.com/connect#p2p={computer_text}"),
        format!("https://space.example.com/connect#p2p={encoded_fragment}"),
        format!("https://space.example.com/connect?pair=nonce#p2p={computer_text}&x=1"),
    ] {
        assert_eq!(
            extract_connect_code(&raw).as_deref(),
            Some(computer_text.as_str())
        );
        assert_eq!(
            direct_code_from_input(raw.trim()).unwrap().as_deref(),
            Some(computer_text.as_str()),
            "{raw}"
        );
    }

    // A one-time pairing token is left for the older token flow, while a
    // link that aimed at a connect code and carries none is refused.
    assert_eq!(direct_code_from_input("not a connect code").unwrap(), None);
    let error = direct_code_from_input("https://space.example.com/connect#p2p=bad")
        .unwrap_err()
        .to_string();
    assert!(error.contains("neha-connect/1"), "{error}");
    let error = direct_code_from_input("neha-connect/2:abc")
        .unwrap_err()
        .to_string();
    assert!(error.contains("neha-connect/1"), "{error}");

    // A device connect code never pairs a Computer.
    let (_, device_text) = code(&identity, false);
    let error = direct_computer_code(&device_text).unwrap_err().to_string();
    assert!(
        error.contains("neha login --connect") && error.contains("computer pair-token --direct"),
        "{error}"
    );
    let error = direct_computer_code(&format!("{computer_text}x"))
        .unwrap_err()
        .to_string();
    assert!(error.contains("not valid or has expired"), "{error}");
    let error = direct_computer_code("neha-connect/1:not-base64!")
        .unwrap_err()
        .to_string();
    assert!(error.contains("not valid or has expired"), "{error}");
}

#[test]
fn a_direct_pairing_config_round_trips_its_canonical_origin_and_target() {
    let identity = P2pIdentity::generate();
    let (computer_code, _) = code(&identity, true);
    let target = target_for(&computer_code);
    let origin = target.peer_origin();
    let config = Config {
        space_key: space_key_for(&origin).unwrap(),
        space_url: origin.clone(),
        computer: COMPUTER.to_owned(),
        token: "machine-token".to_owned(),
        workspace: PathBuf::from("/workspaces/direct"),
        max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
        trust_space_builds: false,
        direct: Some(saved_direct_target(&target)),
        bridge: None,
        max_background_processes_pinned: false,
    };
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("computer.json");
    Pairings::single(config.clone()).save_to(&path).unwrap();

    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["spaces"][0]["space_url"], origin);
    assert_eq!(
        saved["spaces"][0]["direct"]["endpoint_id"],
        target.endpoint_id
    );
    assert_eq!(
        saved["spaces"][0]["direct"]["relay_url"],
        "https://relay.example.com"
    );
    assert!(saved["spaces"][0].get("bridge").is_none(), "{saved}");
    assert_eq!(saved["spaces"][0]["space_key"], origin);

    let loaded = Pairings::load_from(&path).unwrap();
    assert_eq!(loaded.spaces(), std::slice::from_ref(&config));
    let saved_target = loaded.spaces()[0].direct.as_ref().unwrap();
    let restored = direct_target_from_saved(saved_target);
    assert_eq!(restored.endpoint_id, target.endpoint_id);
    assert_eq!(restored.hints, target.hints);
    assert_eq!(restored.relay_url, target.relay_url);
    assert_eq!(restored.ca_sha256, target.ca_sha256);
    assert_eq!(restored.qad_port, target.qad_port);
    assert_eq!(restored.relay_token, target.relay_token);
    assert_eq!(restored.cookie_name, target.cookie_name);
    assert!(restored.is_usable());

    // A direct record whose saved origin is not its target's canonical
    // origin is refused instead of serving another Space.
    let mut mismatched = config.clone();
    mismatched.space_url = "https://other.p2p.neha.invalid".to_owned();
    mismatched.space_key = "https://other.p2p.neha.invalid".to_owned();
    std::fs::write(
        &path,
        serde_json::to_vec(&serde_json::json!({
            "version": 2,
            "spaces": [mismatched],
        }))
        .unwrap(),
    )
    .unwrap();
    let error = format!("{:#}", Pairings::load_from(&path).unwrap_err());
    assert!(error.contains("direct target does not match"), "{error}");
}

#[test]
fn a_renewed_relay_grant_replaces_only_the_grant_of_its_pairing() {
    let identity = P2pIdentity::generate();
    let (computer_code, _) = code(&identity, true);
    let target = target_for(&computer_code);
    let origin = target.peer_origin();
    let config = Config {
        space_key: space_key_for(&origin).unwrap(),
        space_url: origin.clone(),
        computer: COMPUTER.to_owned(),
        token: "machine-token".to_owned(),
        workspace: PathBuf::from("/workspaces/direct"),
        max_background_processes: neha_computer::local::DEFAULT_MAX_BACKGROUND_PER_COMPUTER,
        direct: Some(saved_direct_target(&target)),
        bridge: None,
        trust_space_builds: false,
        max_background_processes_pinned: false,
    };
    let directory = tempfile::tempdir().unwrap();
    let path = directory.path().join("computer.json");
    Pairings::single(config.clone()).save_to(&path).unwrap();

    let renewed = "neha-grant/1:renewed";
    Pairings::save_direct_relay_token_at(&path, &config.space_key, renewed).unwrap();
    let mut expected = config.clone();
    expected.direct.as_mut().unwrap().relay_token = Some(renewed.to_owned());
    let expected = [expected];
    assert_eq!(Pairings::load_from(&path).unwrap().spaces(), expected);

    // A pairing the table no longer holds changes nothing.
    let error =
        Pairings::save_direct_relay_token_at(&path, "https://other.p2p.neha.invalid", renewed)
            .unwrap_err();
    assert!(
        format!("{error:#}").contains("no longer saved"),
        "{error:#}"
    );
    assert_eq!(Pairings::load_from(&path).unwrap().spaces(), expected);
}

#[test]
fn a_pending_direct_pairing_is_private_and_resumed_by_the_same_exchange() {
    let directory = tempfile::tempdir().unwrap();
    let path = pending_direct_path_in(directory.path());
    assert!(path.ends_with("pending_direct_pair.json"));
    assert!(PendingDirectPair::load_from(&path).unwrap().is_none());

    let identity = P2pIdentity::generate();
    let (computer_code, computer_text) = code(&identity, true);
    let origin = peer_origin_from_code(&computer_code);
    let first =
        pending_direct_for(&path, &computer_text, &origin, "/workspaces/a", "pluto").unwrap();
    assert_eq!(first.version, 1);
    assert_eq!(first.code, computer_text);
    assert_eq!(first.space_url, origin);
    assert_eq!(first.machine, "pluto");
    assert_eq!(first.name, "pluto");
    assert_eq!(first.workspace, "/workspaces/a");
    assert!(!first.request_id.is_empty() && first.request_id.len() <= 128);
    assert!(crate::client::is_pairing_token(&first.credential));
    assert!(!format!("{first:?}").contains(&computer_text));
    assert!(!format!("{first:?}").contains(&first.credential));

    let saved: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(saved["version"], 1);
    assert_eq!(saved["code"], computer_text);
    assert_eq!(saved["space_url"], origin);
    assert_eq!(saved["request_id"], first.request_id);
    assert_eq!(saved["credential"], first.credential);
    assert_eq!(saved["machine"], "pluto");
    assert_eq!(saved["name"], "pluto");
    assert_eq!(saved["workspace"], "/workspaces/a");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt as _;
        let mode = std::fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(
            mode & 0o777,
            0o600,
            "the pending direct pairing is private to the machine user"
        );
    }

    // The same code, Space, and Workspace resume the same exchange without
    // rewriting the file, so a retry sends the identical pairing frame.
    let bytes = std::fs::read(&path).unwrap();
    let resumed =
        pending_direct_for(&path, &computer_text, &origin, "/workspaces/a", "pluto").unwrap();
    assert_eq!(resumed, first);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);

    // Another code or Workspace starts a new exchange.
    let (other_code, other_text) = code(&identity, true);
    let other_origin = peer_origin_from_code(&other_code);
    let mut current = first;
    for (code, space_url, workspace) in [
        (other_text.as_str(), other_origin.as_str(), "/workspaces/a"),
        (computer_text.as_str(), origin.as_str(), "/workspaces/b"),
    ] {
        let next = pending_direct_for(&path, code, space_url, workspace, "pluto").unwrap();
        assert_ne!(next.request_id, current.request_id);
        assert_ne!(next.credential, current.credential);
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["request_id"], next.request_id);
        assert_eq!(saved["credential"], next.credential);
        current = next;
    }
}

#[test]
fn a_pending_direct_pairing_that_cannot_be_resumed_is_replaced() {
    let directory = tempfile::tempdir().unwrap();
    let path = pending_direct_path_in(directory.path());
    let identity = P2pIdentity::generate();
    let (computer_code, computer_text) = code(&identity, true);
    let origin = peer_origin_from_code(&computer_code);
    let good =
        pending_direct_for(&path, &computer_text, &origin, "/workspaces/a", "pluto").unwrap();
    let mutated = |field: &str, value: serde_json::Value| {
        let mut document = serde_json::to_value(&good).unwrap();
        document[field] = value;
        document.to_string()
    };
    let (_, device_text) = code(&identity, false);
    let documents = [
        "not json at all".to_owned(),
        serde_json::json!({"version": 1}).to_string(),
        mutated("version", serde_json::json!(2)),
        mutated("credential", serde_json::json!("short")),
        mutated("request_id", serde_json::json!(" previous-request ")),
        mutated("request_id", serde_json::json!("")),
        mutated("request_id", serde_json::json!("a".repeat(129))),
        mutated("workspace", serde_json::json!(" ")),
        mutated("machine", serde_json::json!("")),
        mutated("name", serde_json::json!(" ")),
        mutated("code", serde_json::json!(device_text)),
        mutated("code", serde_json::json!("neha-connect/1:not-base64!")),
        mutated(
            "space_url",
            serde_json::json!("https://other.p2p.neha.invalid"),
        ),
    ];
    for document in documents {
        std::fs::write(&path, &document).unwrap();
        assert!(
            PendingDirectPair::load_from(&path).unwrap().is_none(),
            "{document}"
        );

        // Pairing replaces the unusable file instead of refusing to run.
        let pending =
            pending_direct_for(&path, &computer_text, &origin, "/workspaces/a", "pluto").unwrap();
        assert_eq!(pending.code, computer_text);
        assert_eq!(pending.workspace, "/workspaces/a");
        let saved: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(saved["request_id"], pending.request_id);
        assert_eq!(saved["credential"], pending.credential);
    }
}
