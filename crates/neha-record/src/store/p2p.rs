//! Stored direct-access pairing rows shared by the storage seam and its
//! backends.

use neha::id::Id;
use neha::time::Timestamp;

/// Which kind of device one paired P2P peer endpoint represents.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum P2pPeerKind {
    /// A Client device allowed to reach the Space directly.
    Client,
    /// A Computer Worker allowed to reach the Space directly.
    Computer,
}

impl P2pPeerKind {
    /// Stable lowercase database name.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Client => "client",
            Self::Computer => "computer",
        }
    }

    /// Parses a stored device-kind string.
    #[must_use]
    pub fn parse(value: &str) -> Option<Self> {
        match value {
            "client" => Some(Self::Client),
            "computer" => Some(Self::Computer),
            _ => None,
        }
    }
}

/// One paired P2P peer endpoint as the store keeps it beside the record.
///
/// A peer is written and read directly, never projected from events. Revoking
/// a peer stamps `revoked_at` so the row stays as history; a restore clears the
/// whole table because every pre-restore pairing is invalid.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct P2pPeer {
    /// Base64url-encoded endpoint identifier, the row's primary key.
    pub peer_endpoint_id: String,
    /// Whether the endpoint is a Client or a Computer Worker.
    pub kind: P2pPeerKind,
    /// The User who paired the endpoint.
    pub owner_user_id: Id,
    /// The Client session the peer was paired for, when it is session-bound.
    pub session_id: Option<Id>,
    /// The Computer the peer was paired for, when it is computer-bound.
    pub computer_id: Option<Id>,
    /// Human-readable device name shown when listing peers.
    pub device_name: String,
    /// When the endpoint was paired.
    pub created_at: Timestamp,
    /// When the endpoint was revoked; `None` while it is active.
    pub revoked_at: Option<Timestamp>,
}

impl P2pPeer {
    /// Returns whether the peer has not been revoked.
    #[must_use]
    pub fn is_active(&self) -> bool {
        self.revoked_at.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::P2pPeerKind;

    #[test]
    fn peer_kinds_round_trip_through_their_stable_names() {
        for (kind, name) in [
            (P2pPeerKind::Client, "client"),
            (P2pPeerKind::Computer, "computer"),
        ] {
            assert_eq!(kind.as_str(), name);
            assert_eq!(P2pPeerKind::parse(name), Some(kind));
        }
        assert_eq!(P2pPeerKind::parse("tablet"), None);
    }
}
