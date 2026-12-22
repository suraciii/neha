//! Peer transport marker for requests that arrived over the self-hosted P2P tunnel.

/// Marks an HTTP request that arrived through the self-hosted P2P transport
/// instead of the loopback listener.
///
/// `neha-p2p` inserts this extension into every request forwarded over an iroh
/// HTTP stream. Local-only routes (ticket-less local bootstrap, loopback-only
/// policy) reject a request that carries this marker or whose peer address is
/// not loopback. The marker carries the remote peer's raw 32-byte Ed25519
/// endpoint key so a Space can match it against `p2p_peers` without depending
/// on the iroh transport crate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct PeerTransport {
    /// Raw 32-byte Ed25519 public key of the remote peer.
    pub endpoint_id: [u8; 32],
}

impl PeerTransport {
    /// Builds a marker for one remote endpoint key.
    #[must_use]
    pub const fn new(endpoint_id: [u8; 32]) -> Self {
        Self { endpoint_id }
    }

    /// Returns the raw endpoint key.
    #[must_use]
    pub const fn endpoint_id(&self) -> [u8; 32] {
        self.endpoint_id
    }

    /// Borrows the raw endpoint key.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8; 32] {
        &self.endpoint_id
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marker_roundtrips_the_endpoint_key() {
        let marker = PeerTransport::new([7; 32]);
        assert_eq!(marker.endpoint_id(), [7; 32]);
        assert_eq!(marker.as_bytes(), &[7; 32]);
    }
}
