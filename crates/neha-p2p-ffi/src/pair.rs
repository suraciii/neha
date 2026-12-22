//! Pairing this device with a Space over `neha-pair/1`.
//!
//! The request frame is the client-kind `PairRequest` the deployment's
//! direct runtime expects (`version`, `kind`, `code`, `device_name`); the
//! answer is validated here and returned as JSON for the shell. The session
//! token is only ever returned, never written to disk.

use std::time::Duration;

use neha_p2p::codec::AdminBootstrapTicket;
use neha_p2p::{ALPN_PAIR, P2pClient, codec::ConnectCodeV1, remote_addr_from_code};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::code::parse_client_code;
use crate::error::FfiError;
use crate::identity;
use crate::target::{DirectTarget, endpoint_options};

/// Whole pairing exchange budget, including the dial.
const PAIR_TIMEOUT: Duration = Duration::from_secs(30);
/// Read budget for the response frame.
const MAX_RESPONSE_BYTES: usize = 64 * 1024;
/// The Space never sends a larger frame; anything above is not an answer.
const MAX_PAIR_FRAME_BYTES: usize = 16 * 1024;
/// Longest device name the Space accepts.
const MAX_DEVICE_NAME_CHARS: usize = 256;
/// Longest relay token accepted from the shell.
const MAX_RELAY_TOKEN_BYTES: usize = 4096;
/// Longest refusal message passed through.
const MAX_ERROR_MESSAGE_CHARS: usize = 256;

/// The request frame of `neha-pair/1`.
#[derive(Serialize)]
struct PairRequest<'a> {
    version: u8,
    kind: &'a str,
    code: String,
    device_name: &'a str,
}

/// The response frame of `neha-pair/1`.
#[derive(Deserialize)]
struct PairResponse {
    #[serde(default)]
    ok: bool,
    #[serde(default)]
    error: Option<String>,
    #[serde(default)]
    token: Option<String>,
    #[serde(default)]
    account: Option<Value>,
    #[serde(default)]
    computer: Option<Value>,
    #[serde(default)]
    direct: Option<Value>,
}

/// Pairs this device with the Space named in `raw_code`.
///
/// Returns `{"token":...,"account":...,"direct":{...},"computer":null}`.
/// `relay_token` is only needed when the Space's relay uses a static token,
/// which a connect code cannot carry.
pub(crate) async fn pair_connect_code(
    raw_code: &str,
    device_name: &str,
    identity_path: &str,
    relay_token: Option<&str>,
) -> Result<String, FfiError> {
    // Validate every argument before the identity file is touched, so a bad
    // code never leaves a key behind.
    let code = parse_client_code(raw_code)?;
    let device_name = validate_device_name(device_name)?;
    let relay_token = validate_relay_token(relay_token)?;
    let path = identity::identity_path(identity_path)?;
    let relay_token = code
        .bootstrap_ticket
        .as_ref()
        .map(AdminBootstrapTicket::encode_token)
        .or(relay_token);
    let options = endpoint_options(
        code.relay_url.as_deref(),
        code.ca_sha256.map(|pin| hex(&pin)).as_deref(),
        code.qad_port,
        relay_token.as_deref(),
    )
    .map_err(FfiError::invalid_connect_code)?;
    let identity = identity::load_identity(&path)?;

    let client = P2pClient::start(&identity, options)
        .await
        .map_err(|error| FfiError::connect(format!("cannot start the P2P client: {error}")))?;
    let outcome = tokio::time::timeout(PAIR_TIMEOUT, exchange(&client, &code, device_name)).await;
    client.close().await;
    match outcome {
        Ok(Ok(output)) => Ok(output),
        Ok(Err(error)) => Err(error),
        Err(_) => Err(FfiError::connect(
            "the Space did not answer the pairing request in time",
        )),
    }
}

fn validate_device_name(device_name: &str) -> Result<&str, FfiError> {
    let device_name = device_name.trim();
    if device_name.is_empty() || device_name.chars().count() > MAX_DEVICE_NAME_CHARS {
        return Err(FfiError::invalid_argument(
            "the device name must be 1 to 256 characters",
        ));
    }
    Ok(device_name)
}

fn validate_relay_token(relay_token: Option<&str>) -> Result<Option<String>, FfiError> {
    let Some(token) = relay_token.map(str::trim).filter(|token| !token.is_empty()) else {
        return Ok(None);
    };
    if token.len() > MAX_RELAY_TOKEN_BYTES {
        return Err(FfiError::invalid_argument("the relay token is too long"));
    }
    Ok(Some(token.to_owned()))
}

/// Sends one request frame and validates the answer.
async fn exchange(
    client: &P2pClient,
    code: &ConnectCodeV1,
    device_name: &str,
) -> Result<String, FfiError> {
    let request = PairRequest {
        version: 1,
        kind: "client",
        code: code.encode().map_err(|error| {
            FfiError::protocol(format!("cannot encode the connect code: {error}"))
        })?,
        device_name,
    };
    let bytes = serde_json::to_vec(&request).map_err(|error| {
        FfiError::protocol(format!("cannot encode the pairing request: {error}"))
    })?;
    let (mut send, mut recv) = client
        .open_bi(remote_addr_from_code(code), ALPN_PAIR)
        .await
        .map_err(|error| FfiError::connect(format!("cannot reach the Space: {error}")))?;
    send.write_all(&bytes)
        .await
        .map_err(|error| FfiError::connect(format!("cannot send the pairing request: {error}")))?;
    send.finish().map_err(|error| {
        FfiError::connect(format!("cannot finish the pairing request: {error}"))
    })?;
    let response = recv
        .read_to_end(MAX_RESPONSE_BYTES)
        .await
        .map_err(|error| FfiError::connect(format!("cannot read the pairing response: {error}")))?;
    parse_response(&response, code)
}

/// Turns the response frame into the shell's JSON.
fn parse_response(response: &[u8], code: &ConnectCodeV1) -> Result<String, FfiError> {
    if response.len() > MAX_PAIR_FRAME_BYTES {
        return Err(FfiError::protocol("the pairing response is too large"));
    }
    let parsed: PairResponse = serde_json::from_slice(response)
        .map_err(|_| FfiError::protocol("the pairing response is not valid JSON"))?;
    if !parsed.ok {
        let reason = parsed
            .error
            .map(|error| {
                error
                    .trim()
                    .chars()
                    .take(MAX_ERROR_MESSAGE_CHARS)
                    .collect::<String>()
            })
            .filter(|error| !error.is_empty())
            .unwrap_or_else(|| "the Space refused the pairing".to_owned());
        return Err(FfiError::PairingRefused { reason });
    }
    let token = parsed
        .token
        .filter(|token| !token.is_empty())
        .ok_or_else(|| FfiError::protocol("the pairing response has no session token"))?;
    let direct = parsed
        .direct
        .ok_or_else(|| FfiError::protocol("the pairing response has no direct target"))?;
    let target = DirectTarget::from_value(&direct).map_err(FfiError::protocol)?;
    if target.endpoint_id().map_err(FfiError::protocol)? != code.space_endpoint_id {
        return Err(FfiError::protocol(
            "the pairing response describes a different Space",
        ));
    }
    let output = json!({
        "token": token,
        "account": parsed.account.unwrap_or(Value::Null),
        "direct": direct,
        "computer": parsed.computer,
    });
    serde_json::to_string(&output)
        .map_err(|error| FfiError::protocol(format!("cannot encode the pairing result: {error}")))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha_p2p::codec::ConnectCodeV1;
    use neha_p2p::identity::P2pIdentity;

    fn code() -> ConnectCodeV1 {
        ConnectCodeV1::decode(
            &neha_p2p::codec::ConnectCodeV1::issue(
                &P2pIdentity::from_bytes([3_u8; 32]),
                neha_p2p::codec::ConnectCodeOptions::default(),
                1_800_000_000,
            )
            .unwrap()
            .encode()
            .unwrap(),
        )
        .unwrap()
    }

    fn direct_label(seed: u8) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(P2pIdentity::from_bytes([seed; 32]).public_bytes())
    }

    #[test]
    fn a_valid_client_answer_becomes_the_shell_json() {
        let frame = serde_json::to_vec(&json!({
            "version": 1,
            "ok": true,
            "kind": "client",
            "token": "session-token",
            "account": {"id": "acct", "display_name": "Owner"},
            "direct": {"endpoint_id": direct_label(3), "hints": ["10.0.0.2:4000"], "cookie_name": "neha_session"},
        }))
        .unwrap();
        let output: Value =
            serde_json::from_str(&parse_response(&frame, &code()).unwrap()).unwrap();
        assert_eq!(output["token"], "session-token");
        assert_eq!(output["account"]["id"], "acct");
        assert_eq!(output["direct"]["endpoint_id"], direct_label(3));
        assert_eq!(output["computer"], Value::Null);
    }

    #[test]
    fn a_refusal_is_reported_verbatim_without_other_fields() {
        let frame = br#"{"version":1,"ok":false,"error":"this pairing code was already used"}"#;
        assert!(matches!(
            parse_response(frame, &code()),
            Err(FfiError::PairingRefused { reason }) if reason == "this pairing code was already used"
        ));
        // A missing or blank error message gets a generic reason.
        for frame in [
            &br#"{"ok":false}"#[..],
            &br#"{"ok":false,"error":"  "}"#[..],
            &br#"{}"#[..],
        ] {
            assert!(matches!(
                parse_response(frame, &code()),
                Err(FfiError::PairingRefused { reason }) if reason == "the Space refused the pairing"
            ));
        }
        // An oversized refusal message is cut.
        let frame = serde_json::to_vec(&json!({"ok": false, "error": "x".repeat(1000)})).unwrap();
        assert!(matches!(
            parse_response(&frame, &code()),
            Err(FfiError::PairingRefused { reason }) if reason.len() == MAX_ERROR_MESSAGE_CHARS
        ));
    }

    #[test]
    fn a_malformed_answer_never_leaks_the_token() {
        let cases: Vec<Vec<u8>> = vec![
            b"not json".to_vec(),
            serde_json::to_vec(&json!({"ok": true, "direct": {"endpoint_id": direct_label(3)}})).unwrap(),
            serde_json::to_vec(&json!({"ok": true, "token": "", "direct": {"endpoint_id": direct_label(3)}})).unwrap(),
            serde_json::to_vec(&json!({"ok": true, "token": "leaked-token"})).unwrap(),
            serde_json::to_vec(&json!({"ok": true, "token": "leaked-token", "direct": {"endpoint_id": "bad"}})).unwrap(),
            serde_json::to_vec(&json!({"ok": true, "token": "leaked-token", "direct": {"endpoint_id": direct_label(9)}})).unwrap(),
            serde_json::to_vec(&json!({"ok": true, "token": "leaked-token", "direct": {"endpoint_id": direct_label(3), "relay_token": "leaked-relay-token"}})).unwrap(),
            vec![0_u8; MAX_PAIR_FRAME_BYTES + 1],
        ];
        for frame in cases {
            let error = parse_response(&frame, &code()).unwrap_err();
            let text = error.to_string();
            assert!(matches!(error, FfiError::Protocol { .. }), "{text}");
            assert!(!text.contains("leaked"), "{text}");
        }
    }

    #[test]
    fn device_names_and_relay_tokens_are_bounded() {
        assert!(validate_device_name(" Pixel ").is_ok());
        assert!(matches!(
            validate_device_name("  "),
            Err(FfiError::InvalidArgument { .. })
        ));
        assert!(validate_device_name(&"名".repeat(257)).is_err());
        assert!(validate_device_name(&"n".repeat(256)).is_ok());
        assert!(validate_relay_token(Some("  ")).unwrap().is_none());
        assert!(validate_relay_token(None).unwrap().is_none());
        assert!(validate_relay_token(Some(" token ")).unwrap().as_deref() == Some("token"));
        assert!(validate_relay_token(Some(&"t".repeat(MAX_RELAY_TOKEN_BYTES + 1))).is_err());
    }
}
