//! The direct target: the JSON the shell saves beside a Space and hands back
//! to start a bridge.
//!
//! The shape is the `DirectTarget` the Space sends in its pairing response
//! (see `crates/neha-app/src/direct.rs`). Every field except `endpoint_id` is
//! optional and unknown fields are ignored, so a target saved by a newer
//! client still loads. Validation is strict about the fields the bridge
//! dials: the Space key must decode, every hint must be an `ip:port`, a relay
//! must be an `https://` origin, a CA pin must be 64 hex digits, and relay-only
//! fields never travel without a relay URL.
//!
//! [`Debug`](std::fmt::Debug) and every error message keep the relay token
//! and the CA pin out of logs.

use std::collections::BTreeMap;
use std::fmt;
use std::net::SocketAddr;

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use neha_p2p::codec::PeerGrant;
use neha_p2p::proxy::{ProxyEnv, proxy_for_target};
use neha_p2p::tls::ca_tls_config_from_pins;
use neha_p2p::{EndpointAddr, EndpointId, EndpointOptions, RelayUrl, TransportAddr, relay_entry};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use url::Url;

/// Largest target JSON accepted; a real one is under 4 KiB.
const MAX_TARGET_BYTES: usize = 64 * 1024;
/// Largest relay URL accepted.
const MAX_RELAY_URL_BYTES: usize = 2048;
/// Largest relay token accepted.
const MAX_RELAY_TOKEN_BYTES: usize = 4096;
/// Most dial hints accepted; the Space publishes a handful.
const MAX_HINTS: usize = 64;

/// A stable description of one direct Space.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DirectTarget {
    /// The Space's endpoint id, base64url encoded.
    pub endpoint_id: String,
    /// Filtered LAN and Tailscale hints, `ip:port`.
    #[serde(default)]
    pub hints: Vec<String>,
    /// The self-hosted relay origin, when one is used.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_url: Option<String>,
    /// The pinned relay CA SHA-256, lowercase hex.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub ca_sha256: Option<String>,
    /// The relay's QUIC address discovery port.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub qad_port: Option<u16>,
    /// A bearer token for the relay; absent for a pure-LAN Space.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_token: Option<String>,
    /// The Host session cookie name, when the peer also signs in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cookie_name: Option<String>,
    /// The Space identity, when the peer is a Client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_id: Option<String>,
    /// The Space address, when the peer is a Client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_address: Option<String>,
    /// The Space display name, when the peer is a Client.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub space_name: Option<String>,
}

impl fmt::Debug for DirectTarget {
    fn fmt(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter
            .debug_struct("DirectTarget")
            .field("endpoint_id", &self.endpoint_id)
            .field("hints", &self.hints.len())
            .field("relay_url", &self.relay_url)
            .field("ca_sha256", &self.ca_sha256.as_ref().map(|_| "<redacted>"))
            .field("qad_port", &self.qad_port)
            .field(
                "relay_token",
                &self.relay_token.as_ref().map(|_| "<redacted>"),
            )
            .field("cookie_name", &self.cookie_name)
            .field("space_id", &self.space_id)
            .field("space_address", &self.space_address)
            .field("space_name", &self.space_name)
            .finish()
    }
}

impl DirectTarget {
    /// Parses and validates a target from the JSON text the shell stored.
    pub(crate) fn from_json(json: &str) -> Result<Self, String> {
        if json.len() > MAX_TARGET_BYTES {
            return Err("the direct target is too large".to_owned());
        }
        let value: Value = serde_json::from_str(json).map_err(|_| TARGET_MALFORMED.to_owned())?;
        Self::from_value(&value)
    }

    /// Validates a target from a decoded JSON value.
    pub(crate) fn from_value(value: &Value) -> Result<Self, String> {
        // The serde message is not echoed on purpose: a type error on the
        // relay token field would repeat the (wrongly typed) token.
        let target: Self =
            serde_json::from_value(value.clone()).map_err(|_| TARGET_MALFORMED.to_owned())?;
        target.validate()
    }

    fn validate(self) -> Result<Self, String> {
        self.endpoint_id()?;
        if self.hints.len() > MAX_HINTS {
            return Err("the direct target has too many hints".to_owned());
        }
        for hint in &self.hints {
            if hint.parse::<SocketAddr>().is_err() {
                return Err("a direct hint is not an ip:port address".to_owned());
            }
        }
        let relay_url = self.relay_url.as_deref().map(str::trim);
        let relay_url = match relay_url {
            Some(url) if !url.is_empty() => Some(url),
            _ => None,
        };
        if let Some(url) = relay_url {
            validate_relay_url(url)?;
        } else if self.ca_sha256.is_some()
            || self.qad_port.is_some()
            || self
                .relay_token
                .as_deref()
                .is_some_and(|token| !token.trim().is_empty())
        {
            return Err("the direct target has relay fields without a relay URL".to_owned());
        }
        if let Some(pin) = &self.ca_sha256
            && parse_ca_pin(pin).is_err()
        {
            return Err("the direct CA pin is not 64 hex digits".to_owned());
        }
        if let Some(token) = &self.relay_token {
            let token = token.trim();
            if token.len() > MAX_RELAY_TOKEN_BYTES {
                return Err("the direct relay token is too long".to_owned());
            }
        }
        Ok(Self {
            relay_url: relay_url.map(str::to_owned),
            ..self
        })
    }

    /// The Space's public key.
    pub(crate) fn endpoint_id(&self) -> Result<EndpointId, String> {
        let label = self.endpoint_id.trim();
        if label.len() > 64 {
            return Err("the direct endpoint id is not a Space key".to_owned());
        }
        let bytes = URL_SAFE_NO_PAD
            .decode(label)
            .map_err(|_| "the direct endpoint id is not base64url".to_owned())?;
        let bytes: [u8; 32] = bytes
            .try_into()
            .map_err(|_| "the direct endpoint id is not a Space key".to_owned())?;
        EndpointId::from_bytes(&bytes)
            .map_err(|_| "the direct endpoint id is not a Space key".to_owned())
    }

    /// The canonical HTTPS origin of the peer, `https://<slug16>.p2p.neha.invalid`.
    pub(crate) fn peer_origin(&self) -> Result<String, String> {
        Ok(format!(
            "https://{}.p2p.neha.invalid",
            neha_p2p::slug16_of(self.endpoint_id()?)
        ))
    }

    /// The dial address: every hint as an IP transport plus the relay.
    pub(crate) fn remote_addr(&self) -> Result<EndpointAddr, String> {
        let id = self.endpoint_id()?;
        let mut addrs: Vec<TransportAddr> = Vec::new();
        for hint in &self.hints {
            let addr: SocketAddr = hint
                .parse()
                .map_err(|_| "a direct hint is not an ip:port address".to_owned())?;
            addrs.push(TransportAddr::Ip(addr));
        }
        if let Some(url) = &self.relay_url
            && let Ok(relay) = url.parse::<RelayUrl>()
        {
            addrs.push(TransportAddr::Relay(relay));
        }
        Ok(EndpointAddr::from_parts(id, addrs))
    }

    /// The endpoint options a client needs to reach this target.
    pub(crate) fn endpoint_options(&self) -> Result<EndpointOptions, String> {
        let token = self
            .relay_token
            .as_deref()
            .map(str::trim)
            .filter(|token| !token.is_empty());
        endpoint_options(
            self.relay_url.as_deref(),
            self.ca_sha256.as_deref(),
            self.qad_port,
            token,
        )
    }
}

const TARGET_MALFORMED: &str = "the direct target JSON is malformed or has a wrong field type";
const GRANT_INVALID: &str = "the relay token is not a Neha relay grant";

/// Validates a relay grant the Space handed the shell for this device.
///
/// Only a `neha-grant/1:` token that parses is accepted; anything else (a
/// static relay token, a bootstrap ticket, damaged text) is refused without
/// echoing it.
pub(crate) fn parse_grant_token(token: &str) -> Result<String, String> {
    let token = token.trim();
    if token.len() > MAX_RELAY_TOKEN_BYTES || !token.starts_with(neha_p2p::codec::PEER_GRANT_PREFIX)
    {
        return Err(GRANT_INVALID.to_owned());
    }
    PeerGrant::decode_token(token).map_err(|_| GRANT_INVALID.to_owned())?;
    Ok(token.to_owned())
}

fn validate_relay_url(url: &str) -> Result<(), String> {
    if url.len() > MAX_RELAY_URL_BYTES {
        return Err("the direct relay URL is too long".to_owned());
    }
    if !url.starts_with("https://") {
        return Err("the direct relay URL must be an https origin".to_owned());
    }
    if url.parse::<RelayUrl>().is_err() {
        return Err("the direct relay URL is not a valid relay origin".to_owned());
    }
    Ok(())
}

/// Parses a 64-digit hex SHA-256 pin.
fn parse_ca_pin(hex: &str) -> Result<[u8; 32], ()> {
    let hex = hex.trim();
    if hex.len() != 64 || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
        return Err(());
    }
    let mut pin = [0_u8; 32];
    for (index, byte) in pin.iter_mut().enumerate() {
        *byte = u8::from_str_radix(&hex[index * 2..index * 2 + 2], 16).map_err(|_| ())?;
    }
    Ok(pin)
}

/// Builds the client endpoint options for one relay configuration.
///
/// Without a relay URL the options are the pure-LAN defaults and every relay
/// field is ignored, exactly like the desktop client. With one, the relay
/// entry carries the token (a pairing bootstrap ticket or a peer grant), a CA
/// pin applies to the relay host, and the proxy comes from the process
/// environment honouring `NO_PROXY`.
pub(crate) fn endpoint_options(
    relay_url: Option<&str>,
    ca_sha256: Option<&str>,
    qad_port: Option<u16>,
    relay_token: Option<&str>,
) -> Result<EndpointOptions, String> {
    let Some(url) = relay_url.map(str::trim).filter(|url| !url.is_empty()) else {
        return Ok(EndpointOptions::default());
    };
    if relay_token.is_some_and(|token| token.len() > MAX_RELAY_TOKEN_BYTES) {
        return Err("the direct relay token is too long".to_owned());
    }
    validate_relay_url(url)?;
    let relay: RelayUrl = url
        .parse()
        .map_err(|_| "the direct relay URL is not a valid relay origin".to_owned())?;
    let parsed = Url::parse(url)
        .map_err(|_| "the direct relay URL is not a valid relay origin".to_owned())?;
    let host = parsed
        .host_str()
        .ok_or_else(|| "the direct relay URL has no host".to_owned())?;
    // The pin verifier keys IPv6 literals without their brackets.
    let pin_host = host
        .trim_start_matches('[')
        .trim_end_matches(']')
        .to_ascii_lowercase();
    let ca_tls_config = ca_sha256
        .map(str::trim)
        .filter(|pin| !pin.is_empty())
        .map(parse_ca_pin)
        .transpose()
        .map_err(|()| "the direct CA pin is not 64 hex digits".to_owned())?
        .map(|pin| ca_tls_config_from_pins(BTreeMap::from([(pin_host, pin)])));
    let proxy_url = proxy_for_target(
        true,
        host,
        parsed.port_or_known_default().unwrap_or(443),
        &ProxyEnv::from_system(),
    );
    Ok(EndpointOptions {
        relays: vec![relay_entry(relay, qad_port, relay_token.map(str::to_owned))],
        loopback_only: false,
        bind_port: None,
        strict_pq: true,
        ca_tls_config,
        proxy_url,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha_p2p::identity::P2pIdentity;
    use serde_json::json;

    /// The endpoint label of a test identity; seed 3's peer label is
    /// `f6uchiv7bwjz33t7`.
    fn endpoint_label(seed: u8) -> String {
        use base64::Engine as _;
        base64::engine::general_purpose::URL_SAFE_NO_PAD
            .encode(P2pIdentity::from_bytes([seed; 32]).public_bytes())
    }

    fn valid() -> Value {
        json!({
            "endpoint_id": endpoint_label(3),
            "hints": ["192.168.1.20:4000", "[fd7a:115c:a1e0::5]:4000"],
            "cookie_name": "neha_session",
            "space_id": "space-1",
        })
    }

    #[test]
    fn a_valid_target_dials_its_hints_and_derives_the_peer_origin() {
        let target = DirectTarget::from_value(&valid()).unwrap();
        let remote = target.remote_addr().unwrap();
        assert_eq!(remote.id, P2pIdentity::from_bytes([3; 32]).endpoint_id());
        assert_eq!(remote.addrs.len(), 2);
        assert_eq!(
            target.peer_origin().unwrap(),
            "https://f6uchiv7bwjz33t7.p2p.neha.invalid"
        );
        assert_eq!(target.endpoint_options().unwrap().relays.len(), 0);
    }

    #[test]
    fn a_relay_target_pins_its_ca_and_passes_its_token() {
        let mut value = valid();
        value["relay_url"] = json!("https://relay.example.com:8443/");
        value["ca_sha256"] = json!("AB".repeat(32));
        value["qad_port"] = json!(443);
        value["relay_token"] = json!("neha-grant/1:abc");
        let target = DirectTarget::from_value(&value).unwrap();
        let options = target.endpoint_options().unwrap();
        assert_eq!(options.relays.len(), 1);
        assert!(options.ca_tls_config.is_some());
        assert_eq!(
            target.peer_origin().unwrap(),
            "https://f6uchiv7bwjz33t7.p2p.neha.invalid"
        );
        assert_eq!(
            target.relay_url.as_deref(),
            Some("https://relay.example.com:8443/")
        );
    }

    #[test]
    fn rejects_missing_or_unusable_space_keys_and_hints() {
        let missing = json!({"hints": []});
        assert!(DirectTarget::from_value(&missing).is_err());
        for endpoint_id in [
            "".to_owned(),
            "not base64".to_owned(),
            "AAAA".to_owned(),
            endpoint_label(3) + "AAAA",
        ] {
            let mut value = valid();
            value["endpoint_id"] = json!(endpoint_id);
            assert!(DirectTarget::from_value(&value).is_err(), "{endpoint_id}");
        }
        let mut value = valid();
        value["hints"] = json!(["relay.example.com:4000"]);
        assert!(DirectTarget::from_value(&value).is_err());
        let mut value = valid();
        value["hints"] = json!([-1]);
        assert!(DirectTarget::from_value(&value).is_err());
        let mut value = valid();
        value["hints"] = json!(vec!["10.0.0.1:4000"; MAX_HINTS + 1]);
        assert!(DirectTarget::from_value(&value).is_err());
    }

    #[test]
    fn rejects_broken_relay_fields_and_relay_fields_without_a_relay() {
        for relay_url in [
            "http://relay.example.com",
            "relay.example.com",
            "https://",
            "not a url",
        ] {
            let mut value = valid();
            value["relay_url"] = json!(relay_url);
            assert!(DirectTarget::from_value(&value).is_err(), "{relay_url}");
        }
        for field in ["qad_port", "relay_token", "ca_sha256"] {
            let mut value = valid();
            value[field] = match field {
                "ca_sha256" => json!("00".repeat(32)),
                "relay_token" => json!("neha-grant/1:token"),
                _ => json!(1),
            };
            let error = DirectTarget::from_value(&value).unwrap_err();
            assert!(error.contains("without a relay URL"), "{field}: {error}");
        }
        let mut value = valid();
        value["relay_url"] = json!("https://relay.example.com");
        for pin in ["", "abc", &"zz".repeat(32), &"00".repeat(31)] {
            value["ca_sha256"] = json!(pin);
            assert!(DirectTarget::from_value(&value).is_err(), "pin {pin}");
        }
        // An empty relay URL means no relay, and an empty token means none.
        let mut value = valid();
        value["relay_url"] = json!("");
        assert!(
            DirectTarget::from_value(&value)
                .unwrap()
                .relay_url
                .is_none()
        );
    }

    #[test]
    fn ignores_unknown_fields_and_redacts_secrets_in_debug_output() {
        let mut value = valid();
        value["future_field"] = json!({"nested": true});
        value["relay_url"] = json!("https://relay.example.com");
        value["relay_token"] = json!("neha-grant/1:secret-token");
        value["ca_sha256"] = json!("ab".repeat(32));
        let target = DirectTarget::from_value(&value).unwrap();
        let debug = format!("{target:?}");
        assert!(!debug.contains("secret-token"), "{debug}");
        assert!(!debug.contains("abab"), "{debug}");
        assert!(debug.contains("<redacted>"));
        // A malformed document or a wrong field type yields the generic reason
        // without echoing the input.
        assert_eq!(
            DirectTarget::from_json("{not json").unwrap_err(),
            "the direct target JSON is malformed or has a wrong field type"
        );
        let mut value = valid();
        value["relay_token"] = json!("secret-token");
        value["relay_url"] = json!("https://relay.example.com");
        value["qad_port"] = json!("secret-port");
        let error = DirectTarget::from_json(&value.to_string()).unwrap_err();
        assert!(!error.contains("secret"), "{error}");
        assert!(DirectTarget::from_json(&" ".repeat(MAX_TARGET_BYTES + 1)).is_err());
    }

    #[test]
    fn only_a_parsable_grant_is_a_relay_grant() {
        let grant = PeerGrant::issue_until(
            &P2pIdentity::from_bytes([9; 32]).secret_key(),
            1_800_000_000 + 30 * 24 * 60 * 60,
            [2; 16],
        )
        .encode_token();
        assert_eq!(parse_grant_token(&format!("  {grant}\n")).unwrap(), grant);
        for refused in [
            "relay-static-token".to_owned(),
            neha_p2p::codec::AdminBootstrapTicket::issue(
                &P2pIdentity::from_bytes([9; 32]).secret_key(),
                1_800_000_000,
            )
            .encode_token(),
            "neha-grant/1:abc".to_owned(),
            format!("neha-grant/1:{}", "a".repeat(MAX_RELAY_TOKEN_BYTES)),
            String::new(),
        ] {
            let error = parse_grant_token(&refused).unwrap_err();
            assert_eq!(error, GRANT_INVALID, "refused {refused:?}");
        }
    }
}
