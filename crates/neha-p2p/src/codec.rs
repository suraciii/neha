//! The compact connect code the Space hands to a pairing device, and the
//! short-lived bootstrap ticket a device presents to the relay.
//!
//! `ConnectCodeV1` is `neha-connect/1:<base64url-no-pad>` over a self-describing
//! binary payload:
//!
//! ```text
//! ver(1) | flags(1) | space_pk(32) | token(32) | expires_at(8 BE) |
//! hints_count(1) + [family(1: 4|6) + ip(4|16) + port(2 BE)]* |
//! [relay_url_len(2 BE) + utf8] | [ca_sha256(32)] | [qad_port(2 BE)] |
//! [bootstrap_ticket(88)]
//! ```
//!
//! Flag bits: bit0 `computer_pair`, bit1 `has_relay`, bit2 `has_ca_pin`,
//! bit3 `has_qad_port`, bit4 `has_bootstrap_ticket`. Unknown flag bits,
//! unknown hint families, non-`https://` relay URLs, missing relay-dependent
//! fields and trailing bytes are rejected.
//!
//! The 32-byte pairing token is `nonce[16] || tag[16]`, where
//! `tag = HMAC-SHA256(space_seed, "neha-connect-pair-v1" || space_pk ||
//! expires_at_be || flags || nonce)[..16]`. [`ConnectCodeV1::issue`] and
//! [`verify_pair_token`] generate and check it in constant time, so a Space can
//! reject a modified code without keeping per-code state.
//!
//! `AdminBootstrapTicket` is an offline-signed, single-use relay credential:
//! `sig = Ed25519(space_key, "neha-p2p-bootstrap-v1" || space_pk || exp_be ||
//! nonce[16])` with a maximum lifetime of ten minutes. It is either a
//! standalone 120-byte token (`space_pk || exp || nonce || sig`) handed to the
//! relay, or an 88-byte suffix of a connect code whose `space_pk` is already
//! known (`exp || nonce || sig`).

use std::fmt;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use hmac::{Hmac, KeyInit as _, Mac as _};
use iroh::{EndpointId, SecretKey, Signature};
use rand::RngExt as _;
use sha2::Sha256;
use subtle::ConstantTimeEq as _;
use thiserror::Error;

use crate::identity::P2pIdentity;

/// Prefix of every version-1 connect code.
pub const CONNECT_CODE_PREFIX: &str = "neha-connect/1:";
/// Wire version of [`ConnectCodeV1`].
pub const CONNECT_CODE_VERSION: u8 = 1;
/// How long a freshly issued connect code stays valid.
pub const CONNECT_CODE_TTL_SECS: u64 = 600;
/// Bytes of the random nonce in a pairing token.
pub const PAIR_TOKEN_NONCE_BYTES: usize = 16;
/// Bytes of the HMAC tag in a pairing token.
pub const PAIR_TOKEN_TAG_BYTES: usize = 16;
/// Domain separator for the pairing-token HMAC.
pub const PAIR_TOKEN_DOMAIN: &[u8] = b"neha-connect-pair-v1";

/// Flag bit 0: the code pairs a Remote Local Computer instead of a device.
pub const FLAG_COMPUTER_PAIR: u8 = 1 << 0;
/// Flag bit 1: a relay URL follows.
pub const FLAG_HAS_RELAY: u8 = 1 << 1;
/// Flag bit 2: a pinned relay CA SHA-256 follows.
pub const FLAG_HAS_CA_PIN: u8 = 1 << 2;
/// Flag bit 3: a QUIC address discovery port follows.
pub const FLAG_HAS_QAD_PORT: u8 = 1 << 3;
/// Flag bit 4: an embedded bootstrap ticket follows.
pub const FLAG_HAS_BOOTSTRAP_TICKET: u8 = 1 << 4;
const FLAGS_KNOWN: u8 = FLAG_COMPUTER_PAIR
    | FLAG_HAS_RELAY
    | FLAG_HAS_CA_PIN
    | FLAG_HAS_QAD_PORT
    | FLAG_HAS_BOOTSTRAP_TICKET;

/// Domain separator for the relay bootstrap ticket signature.
pub const TICKET_DOMAIN: &[u8] = b"neha-p2p-bootstrap-v1";
/// Maximum lifetime of a bootstrap ticket.
pub const TICKET_TTL_SECS: u64 = 600;
/// Prefix of a long-lived relay peer grant token.
pub const PEER_GRANT_PREFIX: &str = "neha-grant/1:";
/// How long a paired peer grant remains valid.
pub const PEER_GRANT_TTL_SECS: u64 = 30 * 24 * 60 * 60;
/// Domain separator for a relay peer grant signature.
const PEER_GRANT_DOMAIN: &[u8] = b"neha-p2p-relay-grant-v1";
/// Bytes of the random nonce in a bootstrap ticket.
pub const TICKET_NONCE_BYTES: usize = 16;

const STANDALONE_TICKET_BYTES: usize = 32 + 8 + TICKET_NONCE_BYTES + 64;
const EMBEDDED_TICKET_BYTES: usize = 8 + TICKET_NONCE_BYTES + 64;

/// A connect code, ticket or pairing token violates the wire contract.
#[derive(Clone, Debug, Error, PartialEq, Eq)]
pub enum ConnectCodeError {
    /// The string does not start with [`CONNECT_CODE_PREFIX`].
    #[error("connect code must start with `{CONNECT_CODE_PREFIX}`")]
    MissingPrefix,
    /// The payload is not unpadded base64url.
    #[error("connect code payload is not valid base64url")]
    InvalidBase64,
    /// The payload ends before a field is complete.
    #[error("connect code is truncated")]
    Truncated,
    /// The version byte is not [`CONNECT_CODE_VERSION`].
    #[error("unsupported connect code version {0}")]
    UnsupportedVersion(u8),
    /// A flag bit outside the known set is set.
    #[error("unknown connect code flags {0:#04x}")]
    UnknownFlags(u8),
    /// A hint uses an address family other than 4 or 6.
    #[error("connect code hint address family {0} is invalid")]
    InvalidHintFamily(u8),
    /// The relay URL is not UTF-8.
    #[error("connect code relay url is not valid UTF-8")]
    RelayUrlUtf8,
    /// The relay URL does not start with `https://`.
    #[error("connect code relay url must use https://")]
    RelayUrlScheme,
    /// The relay URL cannot be parsed.
    #[error("connect code relay url is invalid")]
    RelayUrlInvalid,
    /// The relay URL does not fit the 2-byte length prefix.
    #[error("connect code relay url is too long")]
    RelayUrlTooLong,
    /// More than 255 hints were requested.
    #[error("connect code has too many hints")]
    TooManyHints,
    /// Bytes remain after the last field.
    #[error("connect code has trailing bytes")]
    TrailingBytes,
    /// A relay-only field is set while the relay URL is absent.
    #[error("connect code carries a relay-only field without a relay url")]
    RelayFieldWithoutRelay,
    /// An embedded ticket was signed for another Space.
    #[error("bootstrap ticket is for a different Space")]
    TicketSpaceMismatch,
    /// A ticket field or token has the wrong shape.
    #[error("bootstrap ticket is malformed")]
    TicketMalformed,
    /// The ticket signer is not one of the expected Space keys.
    #[error("bootstrap ticket is signed by an untrusted key")]
    TicketUntrustedIssuer,
    /// The ticket's expiry is in the past.
    #[error("bootstrap ticket has expired")]
    TicketExpired,
    /// The ticket claims a lifetime longer than [`TICKET_TTL_SECS`].
    #[error("bootstrap ticket expiry exceeds the {TICKET_TTL_SECS} second maximum")]
    TicketTtlExceeded,
    /// The Ed25519 signature does not match the ticket body.
    #[error("invalid bootstrap ticket signature")]
    TicketBadSignature,
    /// The standalone ticket token is not base64url.
    #[error("bootstrap ticket token is not valid base64url")]
    TicketTokenBase64,
    /// The standalone ticket token does not decode to 120 bytes.
    #[error("bootstrap ticket token must decode to 120 bytes")]
    TicketTokenLength,
    /// The connect code's expiry is in the past.
    #[error("connect code has expired")]
    Expired,
    /// The connect code was issued by a different Space identity.
    #[error("connect code is for a different Space")]
    WrongSpace,
    /// The pairing token tag does not match the code contents.
    #[error("connect code pairing token is invalid")]
    InvalidPairToken,
    /// The identity seed could not be used as an HMAC key.
    #[error("the p2p identity key cannot be used for pairing tokens")]
    PairTokenKey,
    /// A 32-byte field is not a valid iroh endpoint id.
    #[error("invalid Space endpoint id")]
    InvalidEndpointId,
}

fn parse_endpoint_id(bytes: &[u8]) -> Result<EndpointId, ConnectCodeError> {
    let bytes: [u8; 32] = bytes
        .try_into()
        .map_err(|_| ConnectCodeError::InvalidEndpointId)?;
    EndpointId::from_bytes(&bytes).map_err(|_| ConnectCodeError::InvalidEndpointId)
}

fn parse_signature(bytes: &[u8]) -> Result<Signature, ConnectCodeError> {
    let bytes: [u8; 64] = bytes
        .try_into()
        .map_err(|_| ConnectCodeError::TicketMalformed)?;
    Ok(Signature::from_bytes(&bytes))
}

/// Offline-signed, single-use relay bootstrap ticket.
///
/// The ticket is signed by the Space's own Ed25519 key, so a relay that trusts
/// that public key can admit a brand-new device without an account system.
/// The signature covers a domain separator, the Space public key, the absolute
/// expiry (Unix seconds) and a 16-byte nonce that the relay remembers until
/// expiry so a leaked ticket cannot be replayed by another endpoint.
#[derive(Clone, PartialEq, Eq)]
pub struct AdminBootstrapTicket {
    /// The Space key that signed the ticket.
    pub space_pk: EndpointId,
    /// Absolute expiry in Unix seconds.
    pub exp: u64,
    /// Random nonce bound to this ticket.
    pub nonce: [u8; TICKET_NONCE_BYTES],
    /// Ed25519 signature over [`Self::signing_bytes`].
    pub sig: Signature,
}

impl fmt::Debug for AdminBootstrapTicket {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AdminBootstrapTicket")
            .field("space_pk", &self.space_pk.fmt_short().to_string())
            .field("exp", &self.exp)
            .field("nonce", &"<redacted>")
            .field("sig", &"<redacted>")
            .finish()
    }
}

impl AdminBootstrapTicket {
    /// Generates a fresh 16-byte nonce.
    #[must_use]
    pub fn random_nonce() -> [u8; TICKET_NONCE_BYTES] {
        rand::rng().random()
    }

    /// The exact bytes covered by the Ed25519 signature.
    #[must_use]
    pub fn signing_bytes(
        space_pk: &EndpointId,
        exp: u64,
        nonce: &[u8; TICKET_NONCE_BYTES],
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(TICKET_DOMAIN.len() + 32 + 8 + TICKET_NONCE_BYTES);
        out.extend_from_slice(TICKET_DOMAIN);
        out.extend_from_slice(space_pk.as_bytes());
        out.extend_from_slice(&exp.to_be_bytes());
        out.extend_from_slice(nonce);
        out
    }

    /// Issues a ticket that expires in [`TICKET_TTL_SECS`] seconds.
    #[must_use]
    pub fn issue(space_key: &SecretKey, now_secs: u64) -> Self {
        let exp = now_secs.saturating_add(TICKET_TTL_SECS);
        Self::issue_until(space_key, exp, Self::random_nonce())
    }

    /// Issues a ticket with an explicit expiry and nonce.
    ///
    /// The caller is responsible for choosing an expiry no later than
    /// [`TICKET_TTL_SECS`] from the verification time; [`Self::verify`] rejects
    /// longer lifetimes.
    #[must_use]
    pub fn issue_until(space_key: &SecretKey, exp: u64, nonce: [u8; TICKET_NONCE_BYTES]) -> Self {
        let space_pk = space_key.public();
        let sig = space_key.sign(&Self::signing_bytes(&space_pk, exp, &nonce));
        Self {
            space_pk,
            exp,
            nonce,
            sig,
        }
    }

    /// Verifies the issuer, expiry window and signature.
    ///
    /// Replay protection is the relay's job: it sees the same ticket on
    /// reconnect attempts and binds the nonce to the presenting endpoint.
    pub fn verify(
        &self,
        now_secs: u64,
        expected_space: &EndpointId,
    ) -> Result<(), ConnectCodeError> {
        if &self.space_pk != expected_space {
            return Err(ConnectCodeError::TicketUntrustedIssuer);
        }
        if now_secs >= self.exp {
            return Err(ConnectCodeError::TicketExpired);
        }
        if self.exp > now_secs.saturating_add(TICKET_TTL_SECS) {
            return Err(ConnectCodeError::TicketTtlExceeded);
        }
        let message = Self::signing_bytes(&self.space_pk, self.exp, &self.nonce);
        self.space_pk
            .verify(&message, &self.sig)
            .map_err(|_| ConnectCodeError::TicketBadSignature)
    }

    /// Encodes the standalone form: `space_pk(32) | exp(8 BE) | nonce(16) | sig(64)`.
    #[must_use]
    pub fn encode_standalone(&self) -> [u8; STANDALONE_TICKET_BYTES] {
        let mut out = [0_u8; STANDALONE_TICKET_BYTES];
        out[..32].copy_from_slice(self.space_pk.as_bytes());
        out[32..40].copy_from_slice(&self.exp.to_be_bytes());
        out[40..56].copy_from_slice(&self.nonce);
        out[56..].copy_from_slice(&self.sig.to_bytes());
        out
    }

    /// Decodes the 120-byte standalone form.
    pub fn decode_standalone(bytes: &[u8]) -> Result<Self, ConnectCodeError> {
        if bytes.len() != STANDALONE_TICKET_BYTES {
            return Err(ConnectCodeError::TicketMalformed);
        }
        let space_pk = parse_endpoint_id(&bytes[..32])?;
        let exp = u64::from_be_bytes(
            bytes[32..40]
                .try_into()
                .map_err(|_| ConnectCodeError::TicketMalformed)?,
        );
        let nonce: [u8; TICKET_NONCE_BYTES] = bytes[40..56]
            .try_into()
            .map_err(|_| ConnectCodeError::TicketMalformed)?;
        let sig = parse_signature(&bytes[56..])?;
        Ok(Self {
            space_pk,
            exp,
            nonce,
            sig,
        })
    }

    /// Encodes the embedded form: `exp(8 BE) | nonce(16) | sig(64)`.
    ///
    /// The Space key is implicit in the surrounding connect code.
    #[must_use]
    pub fn encode_embedded(&self) -> [u8; EMBEDDED_TICKET_BYTES] {
        let mut out = [0_u8; EMBEDDED_TICKET_BYTES];
        out[..8].copy_from_slice(&self.exp.to_be_bytes());
        out[8..24].copy_from_slice(&self.nonce);
        out[24..].copy_from_slice(&self.sig.to_bytes());
        out
    }

    /// Decodes the 88-byte embedded form using the connect code's Space key.
    pub fn decode_embedded(space_pk: &EndpointId, bytes: &[u8]) -> Result<Self, ConnectCodeError> {
        if bytes.len() != EMBEDDED_TICKET_BYTES {
            return Err(ConnectCodeError::TicketMalformed);
        }
        let exp = u64::from_be_bytes(
            bytes[..8]
                .try_into()
                .map_err(|_| ConnectCodeError::TicketMalformed)?,
        );
        let nonce: [u8; TICKET_NONCE_BYTES] = bytes[8..24]
            .try_into()
            .map_err(|_| ConnectCodeError::TicketMalformed)?;
        let sig = parse_signature(&bytes[24..])?;
        Ok(Self {
            space_pk: *space_pk,
            exp,
            nonce,
            sig,
        })
    }

    /// The base64url token handed to a relay as its bearer credential.
    #[must_use]
    pub fn encode_token(&self) -> String {
        URL_SAFE_NO_PAD.encode(self.encode_standalone())
    }

    /// Parses a base64url token produced by [`Self::encode_token`].
    pub fn decode_token(token: &str) -> Result<Self, ConnectCodeError> {
        let bytes = URL_SAFE_NO_PAD
            .decode(token.trim())
            .map_err(|_| ConnectCodeError::TicketTokenBase64)?;
        if bytes.len() != STANDALONE_TICKET_BYTES {
            return Err(ConnectCodeError::TicketTokenLength);
        }
        Self::decode_standalone(&bytes)
    }
}

/// A long-lived relay grant for a peer that already paired with the Space.
///
/// A connect code carries only a ten-minute bootstrap ticket. The pairing
/// response gives the new peer a grant signed by the same Space key with a
/// month-long lifetime, so a relay reconnect or restart does not require a
/// fresh pairing while the Space key itself remains the trust root.
#[derive(Clone, PartialEq, Eq)]
pub struct PeerGrant {
    /// The Space key that signed the grant.
    pub space_pk: EndpointId,
    /// Absolute expiry in Unix seconds.
    pub exp: u64,
    /// Random nonce bound to this grant.
    pub nonce: [u8; TICKET_NONCE_BYTES],
    /// Ed25519 signature over [`Self::signing_bytes`].
    pub sig: Signature,
}

impl fmt::Debug for PeerGrant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PeerGrant")
            .field("space_pk", &self.space_pk.fmt_short().to_string())
            .field("exp", &self.exp)
            .field("nonce", &"<redacted>")
            .field("sig", &"<redacted>")
            .finish()
    }
}

impl PeerGrant {
    /// Generates a fresh 16-byte nonce.
    #[must_use]
    pub fn random_nonce() -> [u8; TICKET_NONCE_BYTES] {
        rand::rng().random()
    }

    /// Issues a grant that expires in [`PEER_GRANT_TTL_SECS`] seconds.
    #[must_use]
    pub fn issue(space_key: &SecretKey, now_secs: u64) -> Self {
        let exp = now_secs.saturating_add(PEER_GRANT_TTL_SECS);
        Self::issue_until(space_key, exp, rand::rng().random())
    }

    /// Issues a grant with an explicit expiry and nonce.
    #[must_use]
    pub fn issue_until(space_key: &SecretKey, exp: u64, nonce: [u8; TICKET_NONCE_BYTES]) -> Self {
        let space_pk = space_key.public();
        let sig = space_key.sign(&Self::signing_bytes(&space_pk, exp, &nonce));
        Self {
            space_pk,
            exp,
            nonce,
            sig,
        }
    }

    /// The exact bytes covered by the Ed25519 signature.
    #[must_use]
    pub fn signing_bytes(
        space_pk: &EndpointId,
        exp: u64,
        nonce: &[u8; TICKET_NONCE_BYTES],
    ) -> Vec<u8> {
        let mut out = Vec::with_capacity(PEER_GRANT_DOMAIN.len() + 32 + 8 + TICKET_NONCE_BYTES);
        out.extend_from_slice(PEER_GRANT_DOMAIN);
        out.extend_from_slice(space_pk.as_bytes());
        out.extend_from_slice(&exp.to_be_bytes());
        out.extend_from_slice(nonce);
        out
    }

    /// Verifies the issuer, expiry window and signature.
    pub fn verify(
        &self,
        now_secs: u64,
        expected_space: &EndpointId,
    ) -> Result<(), ConnectCodeError> {
        if &self.space_pk != expected_space {
            return Err(ConnectCodeError::TicketUntrustedIssuer);
        }
        if now_secs >= self.exp {
            return Err(ConnectCodeError::TicketExpired);
        }
        if self.exp > now_secs.saturating_add(PEER_GRANT_TTL_SECS) {
            return Err(ConnectCodeError::TicketTtlExceeded);
        }
        let message = Self::signing_bytes(&self.space_pk, self.exp, &self.nonce);
        self.space_pk
            .verify(&message, &self.sig)
            .map_err(|_| ConnectCodeError::TicketBadSignature)
    }

    /// Encodes the prefixed base64url token handed to a relay.
    #[must_use]
    pub fn encode_token(&self) -> String {
        let mut out = [0_u8; STANDALONE_TICKET_BYTES];
        out[..32].copy_from_slice(self.space_pk.as_bytes());
        out[32..40].copy_from_slice(&self.exp.to_be_bytes());
        out[40..56].copy_from_slice(&self.nonce);
        out[56..].copy_from_slice(&self.sig.to_bytes());
        format!("{PEER_GRANT_PREFIX}{}", URL_SAFE_NO_PAD.encode(out))
    }

    /// Parses a token produced by [`Self::encode_token`].
    pub fn decode_token(token: &str) -> Result<Self, ConnectCodeError> {
        let Some(encoded) = token.strip_prefix(PEER_GRANT_PREFIX) else {
            return Err(ConnectCodeError::TicketTokenBase64);
        };
        let bytes = URL_SAFE_NO_PAD
            .decode(encoded)
            .map_err(|_| ConnectCodeError::TicketTokenBase64)?;
        if bytes.len() != STANDALONE_TICKET_BYTES {
            return Err(ConnectCodeError::TicketTokenLength);
        }
        let space_pk = parse_endpoint_id(&bytes[..32])?;
        let exp = u64::from_be_bytes(
            bytes[32..40]
                .try_into()
                .map_err(|_| ConnectCodeError::TicketMalformed)?,
        );
        let nonce: [u8; TICKET_NONCE_BYTES] = bytes[40..56]
            .try_into()
            .map_err(|_| ConnectCodeError::TicketMalformed)?;
        let sig = parse_signature(&bytes[56..])?;
        Ok(Self {
            space_pk,
            exp,
            nonce,
            sig,
        })
    }
}

/// Options for [`ConnectCodeV1::issue`].
#[derive(Clone, Debug)]
pub struct ConnectCodeOptions {
    /// Pair a Remote Local Computer instead of a device.
    pub computer_pair: bool,
    /// Validity window from the issuing time; defaults to [`CONNECT_CODE_TTL_SECS`].
    pub ttl_secs: u64,
    /// LAN/Tailscale hints to publish, already filtered from virtual interfaces.
    pub hints: Vec<SocketAddr>,
    /// Self-hosted relay URL; must be `https://`.
    pub relay_url: Option<String>,
    /// SHA-256 of the relay CA certificate, for private/self-signed CAs.
    pub ca_sha256: Option<[u8; 32]>,
    /// Relay QUIC address discovery port.
    pub qad_port: Option<u16>,
    /// Short-lived relay bootstrap ticket.
    pub bootstrap_ticket: Option<AdminBootstrapTicket>,
}

impl Default for ConnectCodeOptions {
    fn default() -> Self {
        Self {
            computer_pair: false,
            ttl_secs: CONNECT_CODE_TTL_SECS,
            hints: Vec::new(),
            relay_url: None,
            ca_sha256: None,
            qad_port: None,
            bootstrap_ticket: None,
        }
    }
}

/// A version-1 connect code.
#[derive(Clone, PartialEq, Eq)]
pub struct ConnectCodeV1 {
    /// Whether the code pairs a Remote Local Computer.
    pub computer_pair: bool,
    /// The Space's Ed25519 public key.
    pub space_endpoint_id: EndpointId,
    /// `nonce[16] || tag[16]`; see [`ConnectCodeV1::issue`].
    pub token: [u8; 32],
    /// Absolute expiry in Unix seconds.
    pub expires_at: u64,
    /// LAN/Tailscale hints.
    pub hints: Vec<SocketAddr>,
    /// Self-hosted relay URL.
    pub relay_url: Option<String>,
    /// Pinned relay CA SHA-256.
    pub ca_sha256: Option<[u8; 32]>,
    /// Relay QUIC address discovery port.
    pub qad_port: Option<u16>,
    /// Embedded relay bootstrap ticket.
    pub bootstrap_ticket: Option<AdminBootstrapTicket>,
}

impl fmt::Debug for ConnectCodeV1 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ConnectCodeV1")
            .field("computer_pair", &self.computer_pair)
            .field(
                "space_endpoint_id",
                &self.space_endpoint_id.fmt_short().to_string(),
            )
            .field("token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .field("hints", &self.hints)
            .field("relay_url", &self.relay_url)
            .field("ca_sha256", &self.ca_sha256.map(|_| "<redacted>"))
            .field("qad_port", &self.qad_port)
            .field("bootstrap_ticket", &self.bootstrap_ticket)
            .finish()
    }
}

impl ConnectCodeV1 {
    /// Issues a code for `identity`, filling the nonce and HMAC tag.
    ///
    /// `expires_at` becomes `now_unix + options.ttl_secs` (saturating). The
    /// returned code passes [`verify_pair_token`] for the same identity until
    /// it expires.
    pub fn issue(
        identity: &P2pIdentity,
        options: ConnectCodeOptions,
        now_unix: u64,
    ) -> Result<Self, ConnectCodeError> {
        let space_endpoint_id = identity.endpoint_id();
        let expires_at = now_unix.saturating_add(options.ttl_secs);
        let mut code = Self {
            computer_pair: options.computer_pair,
            space_endpoint_id,
            token: [0_u8; 32],
            expires_at,
            hints: options.hints,
            relay_url: options.relay_url,
            ca_sha256: options.ca_sha256,
            qad_port: options.qad_port,
            bootstrap_ticket: options.bootstrap_ticket,
        };
        let flags = code.flags()?;
        let nonce: [u8; PAIR_TOKEN_NONCE_BYTES] = rand::rng().random();
        let tag = pair_token_tag(identity, &space_endpoint_id, expires_at, flags, &nonce)?;
        code.token[..PAIR_TOKEN_NONCE_BYTES].copy_from_slice(&nonce);
        code.token[PAIR_TOKEN_NONCE_BYTES..].copy_from_slice(&tag);
        Ok(code)
    }

    /// Returns the wire flag byte implied by the current fields.
    fn flags(&self) -> Result<u8, ConnectCodeError> {
        if self.hints.len() > u8::MAX as usize {
            return Err(ConnectCodeError::TooManyHints);
        }
        if let Some(url) = &self.relay_url {
            validate_relay_url(url)?;
        }
        if self.relay_url.is_none()
            && (self.ca_sha256.is_some()
                || self.qad_port.is_some()
                || self.bootstrap_ticket.is_some())
        {
            return Err(ConnectCodeError::RelayFieldWithoutRelay);
        }
        if let Some(ticket) = &self.bootstrap_ticket
            && ticket.space_pk != self.space_endpoint_id
        {
            return Err(ConnectCodeError::TicketSpaceMismatch);
        }
        let mut flags = 0_u8;
        if self.computer_pair {
            flags |= FLAG_COMPUTER_PAIR;
        }
        if self.relay_url.is_some() {
            flags |= FLAG_HAS_RELAY;
        }
        if self.ca_sha256.is_some() {
            flags |= FLAG_HAS_CA_PIN;
        }
        if self.qad_port.is_some() {
            flags |= FLAG_HAS_QAD_PORT;
        }
        if self.bootstrap_ticket.is_some() {
            flags |= FLAG_HAS_BOOTSTRAP_TICKET;
        }
        Ok(flags)
    }

    /// Encodes the code as `neha-connect/1:<base64url>`.
    pub fn encode(&self) -> Result<String, ConnectCodeError> {
        let flags = self.flags()?;
        let mut out = Vec::with_capacity(128);
        out.push(CONNECT_CODE_VERSION);
        out.push(flags);
        out.extend_from_slice(self.space_endpoint_id.as_bytes());
        out.extend_from_slice(&self.token);
        out.extend_from_slice(&self.expires_at.to_be_bytes());
        out.push(self.hints.len() as u8);
        for hint in &self.hints {
            match hint.ip() {
                IpAddr::V4(ip) => {
                    out.push(4);
                    out.extend_from_slice(&ip.octets());
                }
                IpAddr::V6(ip) => {
                    out.push(6);
                    out.extend_from_slice(&ip.octets());
                }
            }
            out.extend_from_slice(&hint.port().to_be_bytes());
        }
        if let Some(url) = &self.relay_url {
            let bytes = url.as_bytes();
            let len = u16::try_from(bytes.len()).map_err(|_| ConnectCodeError::RelayUrlTooLong)?;
            out.extend_from_slice(&len.to_be_bytes());
            out.extend_from_slice(bytes);
        }
        if let Some(pin) = &self.ca_sha256 {
            out.extend_from_slice(pin);
        }
        if let Some(port) = self.qad_port {
            out.extend_from_slice(&port.to_be_bytes());
        }
        if let Some(ticket) = &self.bootstrap_ticket {
            out.extend_from_slice(&ticket.encode_embedded());
        }
        Ok(format!(
            "{CONNECT_CODE_PREFIX}{}",
            URL_SAFE_NO_PAD.encode(&out)
        ))
    }

    /// Decodes and structurally validates a code.
    ///
    /// Expiry and pairing-token authenticity are checked by
    /// [`verify_pair_token`].
    pub fn decode(raw: &str) -> Result<Self, ConnectCodeError> {
        let payload = raw
            .trim()
            .strip_prefix(CONNECT_CODE_PREFIX)
            .ok_or(ConnectCodeError::MissingPrefix)?;
        let bytes = URL_SAFE_NO_PAD
            .decode(payload)
            .map_err(|_| ConnectCodeError::InvalidBase64)?;
        let mut cursor = bytes.as_slice();

        fn take<'a>(cursor: &mut &'a [u8], n: usize) -> Result<&'a [u8], ConnectCodeError> {
            if cursor.len() < n {
                return Err(ConnectCodeError::Truncated);
            }
            let (head, tail) = cursor.split_at(n);
            *cursor = tail;
            Ok(head)
        }

        let version = take(&mut cursor, 1)?[0];
        if version != CONNECT_CODE_VERSION {
            return Err(ConnectCodeError::UnsupportedVersion(version));
        }
        let flags = take(&mut cursor, 1)?[0];
        if flags & !FLAGS_KNOWN != 0 {
            return Err(ConnectCodeError::UnknownFlags(flags));
        }
        let space_endpoint_id = parse_endpoint_id(take(&mut cursor, 32)?)?;
        let token: [u8; 32] = take(&mut cursor, 32)?
            .try_into()
            .map_err(|_| ConnectCodeError::Truncated)?;
        let expires_at = u64::from_be_bytes(
            take(&mut cursor, 8)?
                .try_into()
                .map_err(|_| ConnectCodeError::Truncated)?,
        );
        let hint_count = take(&mut cursor, 1)?[0];
        let mut hints = Vec::with_capacity(hint_count as usize);
        for _ in 0..hint_count {
            let family = take(&mut cursor, 1)?[0];
            let ip = match family {
                4 => {
                    let octets: [u8; 4] = take(&mut cursor, 4)?
                        .try_into()
                        .map_err(|_| ConnectCodeError::Truncated)?;
                    IpAddr::V4(Ipv4Addr::from(octets))
                }
                6 => {
                    let octets: [u8; 16] = take(&mut cursor, 16)?
                        .try_into()
                        .map_err(|_| ConnectCodeError::Truncated)?;
                    IpAddr::V6(Ipv6Addr::from(octets))
                }
                other => return Err(ConnectCodeError::InvalidHintFamily(other)),
            };
            let port = u16::from_be_bytes(
                take(&mut cursor, 2)?
                    .try_into()
                    .map_err(|_| ConnectCodeError::Truncated)?,
            );
            hints.push(SocketAddr::new(ip, port));
        }
        let relay_url = if flags & FLAG_HAS_RELAY != 0 {
            let len = usize::from(u16::from_be_bytes(
                take(&mut cursor, 2)?
                    .try_into()
                    .map_err(|_| ConnectCodeError::Truncated)?,
            ));
            let url = std::str::from_utf8(take(&mut cursor, len)?)
                .map_err(|_| ConnectCodeError::RelayUrlUtf8)?
                .to_string();
            validate_relay_url(&url)?;
            Some(url)
        } else {
            None
        };
        let ca_sha256 = if flags & FLAG_HAS_CA_PIN != 0 {
            Some(
                take(&mut cursor, 32)?
                    .try_into()
                    .map_err(|_| ConnectCodeError::Truncated)?,
            )
        } else {
            None
        };
        let qad_port = if flags & FLAG_HAS_QAD_PORT != 0 {
            Some(u16::from_be_bytes(
                take(&mut cursor, 2)?
                    .try_into()
                    .map_err(|_| ConnectCodeError::Truncated)?,
            ))
        } else {
            None
        };
        let bootstrap_ticket = if flags & FLAG_HAS_BOOTSTRAP_TICKET != 0 {
            Some(AdminBootstrapTicket::decode_embedded(
                &space_endpoint_id,
                take(&mut cursor, EMBEDDED_TICKET_BYTES)?,
            )?)
        } else {
            None
        };
        if !cursor.is_empty() {
            return Err(ConnectCodeError::TrailingBytes);
        }
        if relay_url.is_none()
            && (ca_sha256.is_some() || qad_port.is_some() || bootstrap_ticket.is_some())
        {
            return Err(ConnectCodeError::RelayFieldWithoutRelay);
        }
        Ok(Self {
            computer_pair: flags & FLAG_COMPUTER_PAIR != 0,
            space_endpoint_id,
            token,
            expires_at,
            hints,
            relay_url,
            ca_sha256,
            qad_port,
            bootstrap_ticket,
        })
    }
}

fn validate_relay_url(url: &str) -> Result<(), ConnectCodeError> {
    if !url.starts_with("https://") {
        return Err(ConnectCodeError::RelayUrlScheme);
    }
    if url.len() > usize::from(u16::MAX) {
        return Err(ConnectCodeError::RelayUrlTooLong);
    }
    url.parse::<iroh::RelayUrl>()
        .map_err(|_| ConnectCodeError::RelayUrlInvalid)?;
    Ok(())
}

/// Computes the 16-byte HMAC tag of a pairing token.
fn pair_token_tag(
    identity: &P2pIdentity,
    space_pk: &EndpointId,
    expires_at: u64,
    flags: u8,
    nonce: &[u8; PAIR_TOKEN_NONCE_BYTES],
) -> Result<[u8; PAIR_TOKEN_TAG_BYTES], ConnectCodeError> {
    let mut mac = Hmac::<Sha256>::new_from_slice(&identity.to_bytes())
        .map_err(|_| ConnectCodeError::PairTokenKey)?;
    mac.update(PAIR_TOKEN_DOMAIN);
    mac.update(space_pk.as_bytes());
    mac.update(&expires_at.to_be_bytes());
    mac.update(&[flags]);
    mac.update(nonce);
    let digest = mac.finalize().into_bytes();
    let mut tag = [0_u8; PAIR_TOKEN_TAG_BYTES];
    tag.copy_from_slice(&digest[..PAIR_TOKEN_TAG_BYTES]);
    Ok(tag)
}

/// Verifies a connect code against the Space identity and the current time.
///
/// Checks that the code names `identity`'s Space, that `now_unix` is before
/// `expires_at`, and that the HMAC tag matches the code contents in constant
/// time.
pub fn verify_pair_token(
    identity: &P2pIdentity,
    code: &ConnectCodeV1,
    now_unix: u64,
) -> Result<(), ConnectCodeError> {
    if code.space_endpoint_id != identity.endpoint_id() {
        return Err(ConnectCodeError::WrongSpace);
    }
    if now_unix >= code.expires_at {
        return Err(ConnectCodeError::Expired);
    }
    let flags = code.flags()?;
    let nonce: [u8; PAIR_TOKEN_NONCE_BYTES] = code.token[..PAIR_TOKEN_NONCE_BYTES]
        .try_into()
        .map_err(|_| ConnectCodeError::InvalidPairToken)?;
    let expected = pair_token_tag(
        identity,
        &code.space_endpoint_id,
        code.expires_at,
        flags,
        &nonce,
    )?;
    let matches: bool = code.token[PAIR_TOKEN_NONCE_BYTES..].ct_eq(&expected).into();
    if !matches {
        return Err(ConnectCodeError::InvalidPairToken);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::P2pIdentity;

    fn hex(bytes: &[u8]) -> String {
        bytes.iter().map(|byte| format!("{byte:02x}")).collect()
    }

    fn reencode(payload: &[u8]) -> String {
        format!("{CONNECT_CODE_PREFIX}{}", URL_SAFE_NO_PAD.encode(payload))
    }

    fn payload(code: &ConnectCodeV1) -> Vec<u8> {
        let raw = code.encode().unwrap();
        URL_SAFE_NO_PAD
            .decode(raw.strip_prefix(CONNECT_CODE_PREFIX).unwrap())
            .unwrap()
    }

    fn minimal_code(space: &P2pIdentity) -> ConnectCodeV1 {
        ConnectCodeV1 {
            computer_pair: false,
            space_endpoint_id: space.endpoint_id(),
            token: [1_u8; 32],
            expires_at: 99,
            hints: vec!["10.0.0.2:1234".parse().unwrap()],
            relay_url: None,
            ca_sha256: None,
            qad_port: None,
            bootstrap_ticket: None,
        }
    }

    fn full_code(space: &P2pIdentity, now: u64) -> ConnectCodeV1 {
        let ticket = AdminBootstrapTicket::issue(&space.secret_key(), now);
        ConnectCodeV1 {
            computer_pair: true,
            space_endpoint_id: space.endpoint_id(),
            token: [5_u8; 32],
            expires_at: now + 600,
            hints: vec![
                "192.168.1.20:4000".parse().unwrap(),
                "[fd7a:115c:a1e0::5]:4000".parse().unwrap(),
                "127.0.0.1:4000".parse().unwrap(),
            ],
            relay_url: Some("https://p2p.example.com".into()),
            ca_sha256: Some([8_u8; 32]),
            qad_port: Some(443),
            bootstrap_ticket: Some(ticket),
        }
    }

    #[test]
    fn minimal_code_matches_the_published_golden_wire_vector() {
        let space = P2pIdentity::from_bytes([3_u8; 32]);
        let code = minimal_code(&space);
        assert_eq!(
            code.encode().unwrap(),
            "neha-connect/1:AQDtSSjGKNHCxurpAziQWZVhKVknOlxj-TY2wUYUrIc30QEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAQEBAAAAAAAAAGMBBAoAAAIE0g"
        );
        assert_eq!(
            ConnectCodeV1::decode(&code.encode().unwrap()).unwrap(),
            code
        );
    }

    #[test]
    fn roundtrips_full_and_minimal_codes() {
        let space = P2pIdentity::from_bytes([3_u8; 32]);
        let now = 1_800_000_000_u64;
        let code = full_code(&space, now);
        let raw = code.encode().unwrap();
        assert!(raw.starts_with(CONNECT_CODE_PREFIX));
        assert_eq!(ConnectCodeV1::decode(&raw).unwrap(), code);

        let minimal = minimal_code(&space);
        let raw = minimal.encode().unwrap();
        assert_eq!(ConnectCodeV1::decode(&raw).unwrap(), minimal);
    }

    #[test]
    fn rejects_trailing_bytes_wrong_version_unknown_flags_and_bad_family() {
        let space = P2pIdentity::from_bytes([3_u8; 32]);
        let code = full_code(&space, 1_800_000_000);
        let mut bytes = payload(&code);
        bytes.push(0);
        assert_eq!(
            ConnectCodeV1::decode(&reencode(&bytes)),
            Err(ConnectCodeError::TrailingBytes)
        );

        let mut bytes = payload(&code);
        bytes[0] = 2;
        assert_eq!(
            ConnectCodeV1::decode(&reencode(&bytes)),
            Err(ConnectCodeError::UnsupportedVersion(2))
        );

        let mut bytes = payload(&code);
        bytes[1] |= 1 << 7;
        assert_eq!(
            ConnectCodeV1::decode(&reencode(&bytes)),
            Err(ConnectCodeError::UnknownFlags(bytes[1]))
        );

        let minimal = minimal_code(&space);
        let mut bytes = payload(&minimal);
        // ver(1) + flags(1) + space(32) + token(32) + exp(8) + count(1) = 75,
        // so the first hint's family byte is at index 75.
        assert_eq!(bytes[74], 1, "one hint");
        assert_eq!(bytes[75], 4, "IPv4 family");
        bytes[75] = 9;
        assert_eq!(
            ConnectCodeV1::decode(&reencode(&bytes)),
            Err(ConnectCodeError::InvalidHintFamily(9))
        );

        // Every truncation of the payload fails instead of panicking.
        let bytes = payload(&code);
        for cut in 0..bytes.len() {
            assert!(
                ConnectCodeV1::decode(&reencode(&bytes[..cut])).is_err(),
                "truncation at {cut} must be rejected"
            );
        }

        assert_eq!(
            ConnectCodeV1::decode("not-a-code"),
            Err(ConnectCodeError::MissingPrefix)
        );
        assert_eq!(
            ConnectCodeV1::decode("neha-connect/1:!!!"),
            Err(ConnectCodeError::InvalidBase64)
        );
    }

    #[test]
    fn decode_rejects_plain_http_relay_urls() {
        let space = P2pIdentity::from_bytes([3_u8; 32]);
        let mut bytes = vec![CONNECT_CODE_VERSION, FLAG_HAS_RELAY];
        bytes.extend_from_slice(space.endpoint_id().as_bytes());
        bytes.extend_from_slice(&[1_u8; 32]);
        bytes.extend_from_slice(&(1_800_000_000_u64).to_be_bytes());
        bytes.push(0);
        let url = b"http://relay.example.com";
        bytes.extend_from_slice(&(url.len() as u16).to_be_bytes());
        bytes.extend_from_slice(url);
        assert_eq!(
            ConnectCodeV1::decode(&reencode(&bytes)),
            Err(ConnectCodeError::RelayUrlScheme)
        );
    }

    #[test]
    fn encode_rejects_inconsistent_fields() {
        let space = P2pIdentity::from_bytes([3_u8; 32]);
        let mut code = minimal_code(&space);
        code.ca_sha256 = Some([1_u8; 32]);
        assert_eq!(code.encode(), Err(ConnectCodeError::RelayFieldWithoutRelay));

        let mut code = minimal_code(&space);
        code.hints = vec!["10.0.0.1:4000".parse().unwrap(); 256];
        assert_eq!(code.encode(), Err(ConnectCodeError::TooManyHints));

        let mut code = minimal_code(&space);
        code.relay_url = Some("http://relay.example.com".into());
        assert_eq!(code.encode(), Err(ConnectCodeError::RelayUrlScheme));

        let foreign = P2pIdentity::from_bytes([4_u8; 32]);
        let mut code = minimal_code(&space);
        code.relay_url = Some("https://p2p.example.com".into());
        code.bootstrap_ticket = Some(AdminBootstrapTicket::issue(&foreign.secret_key(), 10));
        assert_eq!(code.encode(), Err(ConnectCodeError::TicketSpaceMismatch));
    }

    #[test]
    fn pairing_token_matches_the_published_hmac_vector() {
        let space = P2pIdentity::from_bytes([3_u8; 32]);
        let nonce = [0x11_u8; 16];
        let tag = pair_token_tag(
            &space,
            &space.endpoint_id(),
            1_800_000_600,
            FLAG_COMPUTER_PAIR,
            &nonce,
        )
        .unwrap();
        assert_eq!(hex(&tag), "ee2f198ff92a2e6ac72aa1ad5d15e8ec");
    }

    #[test]
    fn issued_codes_verify_until_expiry_and_reject_tampering() {
        let space = P2pIdentity::from_bytes([3_u8; 32]);
        let now = 1_800_000_000_u64;
        let options = ConnectCodeOptions {
            computer_pair: true,
            hints: vec!["192.168.1.20:4000".parse().unwrap()],
            relay_url: Some("https://p2p.example.com".into()),
            qad_port: Some(443),
            ..ConnectCodeOptions::default()
        };
        let code = ConnectCodeV1::issue(&space, options, now).unwrap();
        assert_eq!(code.expires_at, now + CONNECT_CODE_TTL_SECS);
        assert_eq!(code.token[..16].len(), 16);
        verify_pair_token(&space, &code, now).unwrap();
        verify_pair_token(&space, &code, code.expires_at - 1).unwrap();
        assert_eq!(
            verify_pair_token(&space, &code, code.expires_at),
            Err(ConnectCodeError::Expired)
        );

        let other = P2pIdentity::from_bytes([9_u8; 32]);
        assert_eq!(
            verify_pair_token(&other, &code, now),
            Err(ConnectCodeError::WrongSpace)
        );

        let mut flipped = code.clone();
        flipped.token[20] ^= 0x01;
        assert_eq!(
            verify_pair_token(&space, &flipped, now),
            Err(ConnectCodeError::InvalidPairToken)
        );

        // Changing a signed field changes the flags or body covered by the tag.
        let mut altered = code.clone();
        altered.computer_pair = false;
        assert_eq!(
            verify_pair_token(&space, &altered, now),
            Err(ConnectCodeError::InvalidPairToken)
        );
        let mut altered = code.clone();
        altered.expires_at += 1;
        assert_eq!(
            verify_pair_token(&space, &altered, now),
            Err(ConnectCodeError::InvalidPairToken)
        );

        // A code roundtrips through the wire format and still verifies.
        let raw = code.encode().unwrap();
        let decoded = ConnectCodeV1::decode(&raw).unwrap();
        verify_pair_token(&space, &decoded, now + 1).unwrap();
    }

    #[test]
    fn bootstrap_ticket_verifies_and_enforces_expiry_ttl_and_issuer() {
        let space = P2pIdentity::from_bytes([4_u8; 32]);
        let now = 1_800_000_000_u64;
        let ticket = AdminBootstrapTicket::issue(&space.secret_key(), now);
        ticket.verify(now + 1, &space.endpoint_id()).unwrap();
        assert_eq!(
            ticket.verify(now + 601, &space.endpoint_id()),
            Err(ConnectCodeError::TicketExpired)
        );
        let other = P2pIdentity::from_bytes([9_u8; 32]);
        assert_eq!(
            ticket.verify(now, &other.endpoint_id()),
            Err(ConnectCodeError::TicketUntrustedIssuer)
        );

        // A correctly signed ticket with a one-hour lifetime is rejected.
        let long = AdminBootstrapTicket::issue_until(
            &space.secret_key(),
            now + 3600,
            AdminBootstrapTicket::random_nonce(),
        );
        assert_eq!(
            long.verify(now, &space.endpoint_id()),
            Err(ConnectCodeError::TicketTtlExceeded)
        );

        // Tampering with the signed body is rejected.
        let mut tampered = ticket.clone();
        let mut sig = tampered.sig.to_bytes();
        sig[0] ^= 0x01;
        tampered.sig = Signature::from_bytes(&sig);
        assert_eq!(
            tampered.verify(now, &space.endpoint_id()),
            Err(ConnectCodeError::TicketBadSignature)
        );
        let mut tampered = ticket.clone();
        tampered.exp -= 1;
        assert_eq!(
            tampered.verify(now, &space.endpoint_id()),
            Err(ConnectCodeError::TicketBadSignature)
        );

        // The standalone token form roundtrips and rejects malformed input.
        let token = ticket.encode_token();
        assert_eq!(AdminBootstrapTicket::decode_token(&token).unwrap(), ticket);
        assert_eq!(
            AdminBootstrapTicket::decode_token("not-base64!"),
            Err(ConnectCodeError::TicketTokenBase64)
        );
        assert_eq!(
            AdminBootstrapTicket::decode_token(&URL_SAFE_NO_PAD.encode([0_u8; 10])),
            Err(ConnectCodeError::TicketTokenLength)
        );

        // The embedded form roundtrips with the connect code's Space key.
        let embedded = ticket.encode_embedded();
        assert_eq!(
            AdminBootstrapTicket::decode_embedded(&space.endpoint_id(), &embedded).unwrap(),
            ticket
        );
        assert_eq!(
            AdminBootstrapTicket::decode_embedded(&space.endpoint_id(), &embedded[..87]),
            Err(ConnectCodeError::TicketMalformed)
        );
        let standalone = ticket.encode_standalone();
        assert_eq!(standalone.len(), 120);
        assert_eq!(
            AdminBootstrapTicket::decode_standalone(&standalone).unwrap(),
            ticket
        );
    }
    #[test]
    fn peer_grant_is_long_lived_and_distinct_from_a_bootstrap_ticket() {
        let space = P2pIdentity::from_bytes([4_u8; 32]);
        let now = 1_800_000_000_u64;
        let grant = PeerGrant::issue(&space.secret_key(), now);
        assert_eq!(grant.exp, now + PEER_GRANT_TTL_SECS);
        grant.verify(now + 1, &space.endpoint_id()).unwrap();
        grant
            .verify(now + PEER_GRANT_TTL_SECS - 1, &space.endpoint_id())
            .unwrap();
        assert_eq!(
            grant.verify(now + PEER_GRANT_TTL_SECS, &space.endpoint_id()),
            Err(ConnectCodeError::TicketExpired)
        );
        let other = P2pIdentity::from_bytes([9_u8; 32]);
        assert_eq!(
            grant.verify(now, &other.endpoint_id()),
            Err(ConnectCodeError::TicketUntrustedIssuer)
        );
        let too_long = PeerGrant::issue_until(
            &space.secret_key(),
            now + PEER_GRANT_TTL_SECS + 1,
            PeerGrant::random_nonce(),
        );
        assert_eq!(
            too_long.verify(now, &space.endpoint_id()),
            Err(ConnectCodeError::TicketTtlExceeded)
        );

        let token = grant.encode_token();
        assert!(token.starts_with(PEER_GRANT_PREFIX));
        assert_eq!(PeerGrant::decode_token(&token).unwrap(), grant);
        // A bootstrap ticket can never be read as a grant and vice versa.
        let bootstrap = AdminBootstrapTicket::issue(&space.secret_key(), now);
        assert_eq!(
            PeerGrant::decode_token(&bootstrap.encode_token()).err(),
            Some(ConnectCodeError::TicketTokenBase64)
        );
        assert_eq!(
            AdminBootstrapTicket::decode_token(&token).err(),
            Some(ConnectCodeError::TicketTokenBase64)
        );
    }
}
