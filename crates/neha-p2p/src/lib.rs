//! Self-hosted peer-to-peer transport for Neha.
//!
//! The crate wraps iroh 1.7 behind Neha's own identity, connect-code, bridge,
//! server and relay policies. It never uses the public n0 relay or the n0
//! address-lookup service: connect codes carry the addresses, and every
//! endpoint binds explicit sockets and requires relay protocol v3 with the
//! X25519MLKEM768 key exchange.
//!
//! The three application protocols are:
//!
//! * [`ALPN_PAIR`] — one bounded pairing request/response frame on one
//!   bi-stream;
//! * [`ALPN_HTTP`] — HTTP/1.1 (including WebSocket upgrades) served by the
//!   application's axum router;
//! * [`ALPN_COMPUTER`] — HTTP/1.1 for Remote Local Computer traffic, served
//!   from its own router and admitted separately by the caller's
//!   [`AdmissionGate`].
//!
//! The local browser reaches a peer through [`LocalBridge`](bridge::LocalBridge):
//! it validates the loopback `Host`, `Origin` and gate cookie, rewrites the
//! request head to the canonical peer origin, and tunnels the raw HTTP/1.1
//! connection over an iroh bi-stream.

pub mod bridge;
pub mod codec;
pub mod hints;
pub mod identity;
pub mod proxy;
#[cfg(feature = "relay-server")]
pub mod relay;
pub mod server;
pub mod sleep;
pub mod tls;

/// The pairing protocol: one bi-stream, one bounded request frame.
pub const ALPN_PAIR: &[u8] = b"neha-pair/1";
/// The HTTP/1.1 and WebSocket protocol for peers.
pub const ALPN_HTTP: &[u8] = b"neha-http/1";
/// The HTTP/1.1 and WebSocket protocol for Remote Local Computer peers.
pub const ALPN_COMPUTER: &[u8] = b"neha-computer/1";

pub use bridge::PeerTransport;
pub use codec::{
    AdminBootstrapTicket, ConnectCodeError, ConnectCodeOptions, ConnectCodeV1, PeerGrant,
    verify_pair_token,
};
pub use identity::{IdentityError, P2pIdentity, slug16_of};
pub use iroh::{EndpointAddr, EndpointId, RelayUrl, TransportAddr};
pub use server::{
    AdmissionGate, ConnectionRegistry, EndpointOptions, P2pClient, P2pError, P2pServer, PairFuture,
    PairHandler, PairOptions, pair_handler, relay_entry, remote_addr_from_code,
};
