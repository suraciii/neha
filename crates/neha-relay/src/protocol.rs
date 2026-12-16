//! The wire protocol shared by the relay server and its tunnel client.
//!
//! Version 1 has three parts:
//! - the WebSocket control handshake (challenge, signed auth, welcome),
//! - the minimal per-stream header the server writes before proxied bytes,
//! - the Ed25519 identity and its deterministic 16-character slug.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use ed25519_dalek::{Signature, Signer as _, SigningKey, VerifyingKey};
use serde::{Deserialize, Serialize};
use sha2::{Digest as _, Sha256};
use thiserror::Error;

/// The only protocol version this build speaks.
pub const PROTOCOL_VERSION: u32 = 1;

/// The domain-separation prefix of the signed handshake message.
const AUTH_PREFIX: &[u8] = b"neha-relay-auth-v1\0";

/// The domain-separation prefix of the slug derivation.
const SLUG_PREFIX: &[u8] = b"neha-relay-v1";

/// The length in bytes of the nonce the server sends.
pub const NONCE_BYTES: usize = 32;

/// The stream header's version byte.
pub const STREAM_HEADER_VERSION: u8 = 1;

/// The error code that tells a client its credential is refused.
pub const ERROR_AUTH_FAILED: &str = "auth_failed";

/// The error code that tells a client to retry later.
pub const ERROR_CAPACITY: &str = "capacity";

/// The error code that tells a client the exchange broke the protocol.
pub const ERROR_PROTOCOL: &str = "protocol";

/// A control message exchanged before Yamux starts.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum HandshakeMessage {
    /// The server's fresh nonce and the domain the client must sign.
    Challenge {
        /// Base64url of [`NONCE_BYTES`] random bytes.
        nonce: String,
        /// The public relay domain, as configured on the server.
        relay_domain: String,
        /// The server's protocol version.
        protocol: u32,
    },
    /// The client's public key and signature over the challenge.
    Auth {
        /// Base64url of the 32-byte Ed25519 public key.
        pubkey: String,
        /// Base64url of the 64-byte Ed25519 signature.
        signature: String,
        /// The client's protocol version.
        protocol: u32,
    },
    /// The server's answer once the tunnel is registered.
    Welcome {
        /// The stable 16-character subdomain label.
        slug: String,
        /// The HTTPS origin the laptop must treat as its external origin.
        external_origin: String,
        /// The most streams the server opens on this tunnel at once.
        max_streams: usize,
    },
    /// A refusal sent before the socket closes.
    Error {
        /// A stable code, such as [`ERROR_AUTH_FAILED`].
        code: String,
        /// A short human-readable reason.
        message: String,
    },
}

/// A protocol-level failure decoding or verifying a message.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum ProtocolError {
    /// A value was not the expected base64url encoding.
    #[error("invalid base64url value: {0}")]
    Encoding(String),
    /// A public key, signature, or nonce had the wrong length.
    #[error("invalid {field} length: expected {expected}, got {actual}")]
    Length {
        /// The field name.
        field: &'static str,
        /// The expected length in bytes.
        expected: usize,
        /// The actual length in bytes.
        actual: usize,
    },
    /// The public key was not a valid Ed25519 point.
    #[error("invalid Ed25519 public key")]
    PublicKey,
    /// The signature did not verify for the message and key.
    #[error("invalid Ed25519 signature")]
    Signature,
}

/// The base64url encoding used in every protocol field.
#[must_use]
pub fn encode_b64(bytes: &[u8]) -> String {
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Decodes one base64url field.
pub fn decode_b64(value: &str) -> Result<Vec<u8>, ProtocolError> {
    URL_SAFE_NO_PAD
        .decode(value)
        .map_err(|error| ProtocolError::Encoding(error.to_string()))
}

/// Generates a fresh 32-byte nonce.
#[must_use]
pub fn fresh_nonce() -> [u8; NONCE_BYTES] {
    let mut nonce = [0_u8; NONCE_BYTES];
    rand::Rng::fill_bytes(&mut rand::rng(), &mut nonce);
    nonce
}

/// Derives the stable 16-character subdomain label from a public key.
///
/// `base32_lower(SHA-256(b"neha-relay-v1" || pk)[0..10])`, with no padding.
#[must_use]
pub fn derive_slug(public_key: &[u8; 32]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(SLUG_PREFIX);
    hasher.update(public_key);
    let digest = hasher.finalize();
    data_encoding::BASE32_NOPAD
        .encode(&digest[..10])
        .to_ascii_lowercase()
}

/// Returns whether `slug` has the exact 16-character lowercase base32 shape.
#[must_use]
pub fn is_slug(slug: &str) -> bool {
    slug.len() == 16
        && slug
            .bytes()
            .all(|byte| matches!(byte, b'a'..=b'z' | b'2'..=b'7'))
}

/// Builds the message signed by the tunnel client.
///
/// It is `b"neha-relay-auth-v1\0" || nonce || relay_domain`, with the nonce's
/// raw 32 bytes and the domain as its UTF-8 bytes.
#[must_use]
pub fn auth_message(nonce: &[u8], relay_domain: &str) -> Vec<u8> {
    let mut message = Vec::with_capacity(AUTH_PREFIX.len() + nonce.len() + relay_domain.len());
    message.extend_from_slice(AUTH_PREFIX);
    message.extend_from_slice(nonce);
    message.extend_from_slice(relay_domain.as_bytes());
    message
}

/// What the server learns from a verified auth message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct VerifiedAuth {
    /// The client's 32-byte Ed25519 public key.
    pub public_key: [u8; 32],
    /// The subdomain label derived from that key.
    pub slug: String,
}

/// Signs a challenge with the client's key and returns the encoded auth fields.
#[must_use]
pub fn sign_auth(signing_key: &SigningKey, nonce: &[u8], relay_domain: &str) -> (String, String) {
    let signature = signing_key.sign(&auth_message(nonce, relay_domain));
    (
        encode_b64(&signing_key.verifying_key().to_bytes()),
        encode_b64(&signature.to_bytes()),
    )
}

/// Verifies an auth message and derives the slug from its public key.
pub fn verify_auth(
    pubkey: &str,
    signature: &str,
    nonce: &[u8],
    relay_domain: &str,
) -> Result<VerifiedAuth, ProtocolError> {
    let public_key = decode_b64(pubkey)?;
    let public_key: [u8; 32] =
        public_key
            .try_into()
            .map_err(|bytes: Vec<u8>| ProtocolError::Length {
                field: "public key",
                expected: 32,
                actual: bytes.len(),
            })?;
    let verifying_key =
        VerifyingKey::from_bytes(&public_key).map_err(|_| ProtocolError::PublicKey)?;
    let signature = decode_b64(signature)?;
    let signature = Signature::from_slice(&signature).map_err(|_| ProtocolError::Signature)?;
    verifying_key
        .verify_strict(&auth_message(nonce, relay_domain), &signature)
        .map_err(|_| ProtocolError::Signature)?;
    Ok(VerifiedAuth {
        slug: derive_slug(&public_key),
        public_key,
    })
}

/// A malformed stream header.
#[derive(Debug, Error, PartialEq, Eq)]
pub enum StreamHeaderError {
    /// The version byte is not one this build understands.
    #[error("unsupported stream header version: {0}")]
    UnsupportedVersion(u8),
    /// The IP kind is not none, IPv4, or IPv6.
    #[error("invalid stream header IP kind: {0}")]
    InvalidIpKind(u8),
    /// The header ended before the bytes its kind requires.
    #[error("truncated stream header")]
    Truncated,
}

/// Encodes the minimal per-stream header the relay writes before HTTP bytes.
///
/// Layout: `[ver: u8 = 1, ip_kind: u8 (0|4|6), ip bytes (0|4|16), port: u16
/// big-endian]`. The port is zero when there is no address.
#[must_use]
pub fn encode_stream_header(peer: Option<SocketAddr>) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(2 + 16 + 2);
    bytes.push(STREAM_HEADER_VERSION);
    match peer {
        None => {
            bytes.push(0);
            bytes.extend_from_slice(&0_u16.to_be_bytes());
        }
        Some(peer) => {
            let (kind, address) = match canonical_ip(peer.ip()) {
                IpAddr::V4(address) => (4_u8, address.octets().to_vec()),
                IpAddr::V6(address) => (6_u8, address.octets().to_vec()),
            };
            bytes.push(kind);
            bytes.extend_from_slice(&address);
            bytes.extend_from_slice(&peer.port().to_be_bytes());
        }
    }
    bytes
}

/// Decodes a complete stream header, returning its peer and consumed length.
pub fn decode_stream_header(
    bytes: &[u8],
) -> Result<(Option<SocketAddr>, usize), StreamHeaderError> {
    let (Some(&version), Some(&kind)) = (bytes.first(), bytes.get(1)) else {
        return Err(StreamHeaderError::Truncated);
    };
    if version != STREAM_HEADER_VERSION {
        return Err(StreamHeaderError::UnsupportedVersion(version));
    }
    let (ip_len, total) = match kind {
        0 => (0, 4),
        4 => (4, 8),
        6 => (16, 20),
        other => return Err(StreamHeaderError::InvalidIpKind(other)),
    };
    if bytes.len() < total {
        return Err(StreamHeaderError::Truncated);
    }
    let port = u16::from_be_bytes([bytes[total - 2], bytes[total - 1]]);
    if ip_len == 0 {
        return Ok((None, total));
    }
    let address = if ip_len == 4 {
        let mut octets = [0_u8; 4];
        octets.copy_from_slice(&bytes[2..6]);
        IpAddr::V4(Ipv4Addr::from(octets))
    } else {
        let mut octets = [0_u8; 16];
        octets.copy_from_slice(&bytes[2..18]);
        IpAddr::V6(Ipv6Addr::from(octets))
    };
    Ok((Some(SocketAddr::new(address, port)), total))
}

/// Returns the total header length for the kind byte at `bytes[1]`.
pub fn stream_header_len(prefix: &[u8]) -> Result<usize, StreamHeaderError> {
    let (Some(&version), Some(&kind)) = (prefix.first(), prefix.get(1)) else {
        return Err(StreamHeaderError::Truncated);
    };
    if version != STREAM_HEADER_VERSION {
        return Err(StreamHeaderError::UnsupportedVersion(version));
    }
    match kind {
        0 => Ok(4),
        4 => Ok(8),
        6 => Ok(20),
        other => Err(StreamHeaderError::InvalidIpKind(other)),
    }
}

/// Returns whether one address is loopback, including an IPv4-mapped IPv6
/// address that reaches the same interface.
#[must_use]
pub fn is_loopback(address: IpAddr) -> bool {
    canonical_ip(address).is_loopback()
}

/// Maps an IPv4-mapped IPv6 address to its IPv4 form.
#[must_use]
pub fn canonical_ip(address: IpAddr) -> IpAddr {
    match address {
        IpAddr::V6(address) => address
            .to_ipv4_mapped()
            .map_or(IpAddr::V6(address), IpAddr::V4),
        address => address,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_slug_is_sixteen_lowercase_base32_characters() {
        let key = SigningKey::from_bytes(&[7_u8; 32]);
        let slug = derive_slug(&key.verifying_key().to_bytes());
        assert_eq!(slug.len(), 16);
        assert!(is_slug(&slug));
        assert_ne!(slug, derive_slug(&[8_u8; 32]));
        // The derivation is a pure function of the public key.
        assert_eq!(slug, derive_slug(&key.verifying_key().to_bytes()));
    }

    #[test]
    fn a_signature_verifies_only_the_challenge_it_signed() {
        let key = SigningKey::from_bytes(&[3_u8; 32]);
        let nonce = [9_u8; NONCE_BYTES];
        let (pubkey, signature) = sign_auth(&key, &nonce, "relay.example.com");
        let verified = verify_auth(&pubkey, &signature, &nonce, "relay.example.com").unwrap();
        assert_eq!(verified.public_key, key.verifying_key().to_bytes());
        assert!(verify_auth(&pubkey, &signature, &nonce, "other.example.com").is_err());
        assert!(
            verify_auth(
                &pubkey,
                &signature,
                &[8_u8; NONCE_BYTES],
                "relay.example.com"
            )
            .is_err()
        );
        assert!(verify_auth("not-base64!", &signature, &nonce, "relay.example.com").is_err());
    }

    #[test]
    fn a_stream_header_round_trips_every_peer_shape() {
        let v4 = SocketAddr::new(IpAddr::V4(Ipv4Addr::new(203, 0, 113, 9)), 51234);
        let v6 = SocketAddr::new(IpAddr::V6("2001:db8::7".parse::<Ipv6Addr>().unwrap()), 443);
        for peer in [None, Some(v4), Some(v6)] {
            let encoded = encode_stream_header(peer);
            let (decoded, used) = decode_stream_header(&encoded).unwrap();
            assert_eq!(decoded, peer);
            assert_eq!(used, encoded.len());
            assert_eq!(stream_header_len(&encoded[..2]).unwrap(), encoded.len());
        }
        assert_eq!(
            decode_stream_header(&[2, 0, 0, 0]),
            Err(StreamHeaderError::UnsupportedVersion(2))
        );
        assert_eq!(
            decode_stream_header(&[1, 5]),
            Err(StreamHeaderError::InvalidIpKind(5))
        );
        assert_eq!(
            decode_stream_header(&[1]),
            Err(StreamHeaderError::Truncated)
        );
    }

    #[test]
    fn an_ipv4_mapped_address_is_canonical_and_loopback() {
        let mapped = IpAddr::V6(Ipv4Addr::new(127, 0, 0, 1).to_ipv6_mapped());
        assert_eq!(
            canonical_ip(mapped),
            IpAddr::V4(Ipv4Addr::new(127, 0, 0, 1))
        );
        assert!(is_loopback(mapped));
        let mapped_public = IpAddr::V6(Ipv4Addr::new(203, 0, 113, 9).to_ipv6_mapped());
        assert_eq!(
            canonical_ip(mapped_public),
            IpAddr::V4(Ipv4Addr::new(203, 0, 113, 9))
        );
        assert!(!is_loopback(mapped_public));
    }
}
