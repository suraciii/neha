//! The process-local P2P revocation ledger.
//!
//! The direct-access transport runtime consults this ledger as well as
//! `p2p_peers`, so a failed database stamp still cannot leave a revoked
//! Session or Computer on the P2P transport. The ledger is a Tier-1 primitive:
//! both the command layer and the Space HTTP server stamp it without depending
//! on each other.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use neha::id::Id;
use neha_record::store::P2pPeer;

/// Peers whose authority was withdrawn in this process. The transport runtime
/// consults this ledger as well as `p2p_peers`, so a failed database stamp
/// still cannot leave a revoked Session or Computer on the P2P transport.
static REVOKED_SESSIONS: OnceLock<Mutex<HashSet<Id>>> = OnceLock::new();
static REVOKED_COMPUTERS: OnceLock<Mutex<HashSet<Id>>> = OnceLock::new();
/// Wakes the deployment's transport runtime whenever the active-peer set may
/// have changed, so it refreshes its admission mirror on the event instead of
/// polling the database.
static DIRECT_PEERS_NOTIFY: OnceLock<tokio::sync::Notify> = OnceLock::new();

/// The notification the deployment's direct-access runtime waits on between
/// admission refreshes.
///
/// Every pairing, revocation ledger update, and owner-wide stamp calls
/// `notify_one()` here; the transport runtime re-reads the active peers when
/// it wakes and still falls back to a slow periodic refresh.
#[must_use]
pub fn direct_peers_notify() -> &'static tokio::sync::Notify {
    DIRECT_PEERS_NOTIFY.get_or_init(tokio::sync::Notify::new)
}

fn revoked_sessions() -> &'static Mutex<HashSet<Id>> {
    REVOKED_SESSIONS.get_or_init(|| Mutex::new(HashSet::new()))
}

fn revoked_computers() -> &'static Mutex<HashSet<Id>> {
    REVOKED_COMPUTERS.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Records that one Session's transport authority is withdrawn.
pub(crate) fn note_revoked_session(session: Id) {
    let recorded = match revoked_sessions().lock() {
        Ok(mut sessions) => {
            sessions.insert(session);
            true
        }
        Err(_) => false,
    };
    // The notification is raised outside the ledger lock: a woken refresh
    // reads this ledger, and a refresh already holding it must not be made
    // to wait on a notifier the waker still holds.
    if recorded {
        direct_peers_notify().notify_one();
    }
}

/// Records that one Computer's transport authority is withdrawn.
pub(crate) fn note_revoked_computer(computer: Id) {
    let recorded = match revoked_computers().lock() {
        Ok(mut computers) => {
            computers.insert(computer);
            true
        }
        Err(_) => false,
    };
    if recorded {
        direct_peers_notify().notify_one();
    }
}

/// Returns whether a peer row has been withdrawn in this process.
pub(crate) fn peer_is_withdrawn(peer: &P2pPeer) -> bool {
    let session_withdrawn = peer.session_id.is_some_and(|session| {
        revoked_sessions()
            .lock()
            .map(|sessions| sessions.contains(&session))
            .unwrap_or(true)
    });
    let computer_withdrawn = peer.computer_id.is_some_and(|computer| {
        revoked_computers()
            .lock()
            .map(|computers| computers.contains(&computer))
            .unwrap_or(true)
    });
    // Session and Computer ids are never reused, so their ledger entries stay
    // for the process lifetime: that also covers a pair that inserts an active
    // row after the revocation stamp. An Account id can be reused when a
    // Member rejoins, so owners are expanded into per-peer ids in the caller
    // instead of keeping a permanent owner marker.
    session_withdrawn || computer_withdrawn
}

#[cfg(test)]
mod tests {
    use super::*;
    use neha::time::Timestamp;
    use neha_record::store::P2pPeerKind;

    fn peer(session: Option<Id>, computer: Option<Id>) -> P2pPeer {
        P2pPeer {
            peer_endpoint_id: "endpoint".to_owned(),
            kind: if computer.is_some() {
                P2pPeerKind::Computer
            } else {
                P2pPeerKind::Client
            },
            owner_user_id: Id::new(),
            session_id: session,
            computer_id: computer,
            device_name: "Test device".to_owned(),
            created_at: Timestamp::now(),
            revoked_at: None,
        }
    }

    #[test]
    fn a_revoked_session_or_computer_is_withdrawn_before_the_database_stamp() {
        let session = Id::new();
        let computer = Id::new();
        let client = peer(Some(session), None);
        let remote = peer(None, Some(computer));
        assert!(!peer_is_withdrawn(&client));
        assert!(!peer_is_withdrawn(&remote));

        note_revoked_session(session);
        assert!(peer_is_withdrawn(&client));
        assert!(!peer_is_withdrawn(&remote));

        note_revoked_computer(computer);
        assert!(peer_is_withdrawn(&remote));
    }

    /// Every ledger stamp wakes the transport runtime, and interest that was
    /// registered before the stamp is not lost.
    #[tokio::test]
    async fn a_revocation_stamp_wakes_the_transport_runtime() {
        let notify = direct_peers_notify();
        // The waiter registers first, exactly as the refresh loop does
        // before it reads the peers.
        let waiting = notify.notified();
        tokio::pin!(waiting);
        note_revoked_computer(Id::new());
        tokio::time::timeout(std::time::Duration::from_millis(200), &mut waiting)
            .await
            .expect("the stamp wakes a registered waiter");

        // A stamp that lands before the waiter registers is still consumed.
        note_revoked_session(Id::new());
        let late = notify.notified();
        tokio::pin!(late);
        assert!(late.as_mut().enable(), "the earlier stamp is still pending");
    }
}
