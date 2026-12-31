//! Stable self-hosted direct-access target descriptor.
//!
//! Pure data shared by the CLI, Computer daemon pairing table, and mobile FFI
//! bridge without pulling transport or P2P dependencies into the domain kernel.
//! [`std::fmt::Debug`] redacts the pinned CA fingerprint and relay bearer token
//! so saved targets never leak secrets into logs.

use std::fmt;

use serde::{Deserialize, Serialize};

/// A stable description of one direct Space, saved beside a credential or in a
/// Computer pairing record.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DirectTarget {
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

#[cfg(test)]
mod tests {
    use super::DirectTarget;

    #[test]
    fn debug_redacts_ca_pin_and_relay_token() {
        let target = DirectTarget {
            endpoint_id: "endpoint-abc".to_owned(),
            hints: vec!["192.168.1.10:4433".to_owned()],
            relay_url: Some("https://relay.example".to_owned()),
            ca_sha256: Some("0123456789abcdef".to_owned()),
            qad_port: Some(4433),
            relay_token: Some("secret-grant-token".to_owned()),
            cookie_name: Some("_neha_host".to_owned()),
            space_id: Some("space-1".to_owned()),
            space_address: Some("alpha".to_owned()),
            space_name: Some("Alpha".to_owned()),
        };
        let rendered = format!("{target:?}");
        assert!(rendered.contains("endpoint-abc"), "{rendered}");
        assert!(rendered.contains("<redacted>"), "{rendered}");
        assert!(!rendered.contains("0123456789abcdef"), "{rendered}");
        assert!(!rendered.contains("secret-grant-token"), "{rendered}");
    }
}
