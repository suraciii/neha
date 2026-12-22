//! Space-side state for self-hosted direct pairing.
//!
//! A direct pair writes an auxiliary `p2p_peers` row: one client device or one
//! Remote Local Computer allowed to reach this Space over the P2P transport.
//! The P2P listener itself lives in the deployment runtime; this module owns
//! the persisted authority and the revocation stamps that listener observes.

use std::collections::HashSet;
use std::sync::{Mutex, OnceLock};

use super::{ApiError, SpaceServer, identity_error};
use crate::commands::store_error;
use neha::id::Id;
use neha::time::Timestamp;
use neha_record::store::{P2pPeer, P2pPeerKind};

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
fn peer_is_withdrawn(peer: &P2pPeer) -> bool {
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
    // Member rejoins, so owners are expanded into per-peer ids below instead
    // of keeping a permanent owner marker.
    session_withdrawn || computer_withdrawn
}

/// The maximum length of a device label written beside a peer.
const MAX_DEVICE_NAME_CHARS: usize = 256;

fn valid_device_name(name: &str) -> bool {
    let name = name.trim();
    !name.is_empty()
        && name.chars().count() <= MAX_DEVICE_NAME_CHARS
        && !name.chars().any(char::is_control)
}

impl SpaceServer {
    /// Returns the Local Space's Owner Account, when it has one.
    pub async fn direct_owner_id(&self) -> Result<Option<Id>, ApiError> {
        Ok(self
            .identity
            .owner_account()
            .await
            .map_err(identity_error)?
            .map(|account| account.id))
    }

    /// Returns every active direct peer, ordered by pairing time, excluding
    /// authorities this process already withdrew even when the database
    /// stamp of that withdrawal failed and must be retried by the caller.
    pub async fn direct_active_peers(&self) -> Result<Vec<P2pPeer>, ApiError> {
        Ok(self
            .store
            .active_p2p_peers()
            .await
            .map_err(store_error)?
            .into_iter()
            .filter(|peer| !peer_is_withdrawn(peer))
            .collect())
    }

    /// Returns the Computer a Remote Local Computer's machine credential
    /// authenticates, for the direct-access routes it reaches.
    ///
    /// The answer is the same the Computer channel handshake gives: the
    /// credential must be finalized, the Computer recorded, and its Owner
    /// still an active Member. `None` for any credential that fails one of
    /// these, so a caller answers one indistinguishable refusal.
    pub async fn direct_authenticate_computer(
        &self,
        credential: &str,
    ) -> Result<Option<Id>, ApiError> {
        let computer = self
            .identity
            .authenticate_computer(credential)
            .await
            .map_err(identity_error)?;
        let Some(computer) = computer else {
            return Ok(None);
        };
        if !super::pairing::computer_is_recorded(self, computer)? {
            return Ok(None);
        }
        let owner = self
            .state
            .read()
            .map_err(|_| ApiError::internal("state lock"))?
            .computers
            .get(&computer)
            .map(|view| view.owner);
        let Some(owner) = owner else {
            return Ok(None);
        };
        if !self.delegated_member_active(owner).await? {
            return Ok(None);
        }
        Ok(Some(computer))
    }

    /// Records a paired Client device and binds it to the Session it received.
    ///
    /// The caller has already verified the one-time connect code and minted
    /// the Session; this method never creates Session authority itself.
    pub async fn direct_pair_client(
        &self,
        endpoint_id: String,
        device_name: String,
        session_id: Id,
    ) -> Result<(), ApiError> {
        let device_name = device_name.trim().to_owned();
        if !valid_device_name(&device_name) {
            return Err(ApiError::invalid_argument(
                "the device name is not usable: it must be 1 to 256 characters and carry no control characters",
            ));
        }
        let owner = self.direct_owner_id().await?.ok_or_else(|| {
            ApiError::unavailable(
                "this Space has no Owner yet; finish setup before pairing a device",
            )
        })?;
        self.refuse_kind_conflict(&endpoint_id, P2pPeerKind::Client)
            .await?;
        self.store
            .upsert_p2p_peer(P2pPeer {
                peer_endpoint_id: endpoint_id,
                kind: P2pPeerKind::Client,
                owner_user_id: owner,
                session_id: Some(session_id),
                computer_id: None,
                device_name,
                created_at: Timestamp::now(),
                revoked_at: None,
            })
            .await
            .map_err(store_error)?;
        direct_peers_notify().notify_one();
        Ok(())
    }

    /// Records one Remote Local Computer paired over the direct transport.
    ///
    /// The machine-generated credential is recorded exactly as the HTTP
    /// one-time-token path records it, and the returned Computer is idempotent
    /// for a retried credential. The caller has already verified the connect
    /// code and bound it to one EndpointId.
    pub async fn direct_pair_computer(
        self: &std::sync::Arc<Self>,
        endpoint_id: String,
        credential: String,
        name: Option<String>,
        workspace: Option<String>,
        device_name: String,
    ) -> Result<Id, ApiError> {
        use crate::server::pairing::{is_pairing_secret, is_pairing_text};
        if !is_pairing_secret(&credential) {
            return Err(ApiError::invalid_argument(
                "the credential must be 32 bytes of URL-safe base64",
            ));
        }
        let name = name
            .as_deref()
            .map(str::trim)
            .filter(|name| !name.is_empty());
        if let Some(name) = name
            && !is_pairing_text(name)
        {
            return Err(ApiError::invalid_argument(
                "the machine name is not usable: it must be at most 256 bytes and carry no control characters",
            ));
        }
        let workspace = match workspace.as_deref() {
            Some(text) if !text.trim().is_empty() => Some(
                crate::commands::computers::normalize_pairing_workspace(text)?,
            ),
            _ => None,
        };
        let device_name = device_name.trim().to_owned();
        if !valid_device_name(&device_name) {
            return Err(ApiError::invalid_argument(
                "the device name is not usable: it must be 1 to 256 characters and carry no control characters",
            ));
        }
        let owner = self.direct_owner_id().await?.ok_or_else(|| {
            ApiError::unavailable(
                "this Space has no Owner yet; finish setup before pairing a device",
            )
        })?;
        self.refuse_kind_conflict(&endpoint_id, P2pPeerKind::Computer)
            .await?;

        // A retried pair after a lost reply carries the same machine
        // credential; the record already names its Computer. A credential
        // belonging to another Computer or another kind is refused.
        let computer = if let Some(existing) = self
            .identity
            .authenticate_computer(&credential)
            .await
            .map_err(identity_error)?
        {
            let owned_local = {
                let state = self
                    .state
                    .read()
                    .map_err(|_| ApiError::internal("state lock"))?;
                state
                    .computers
                    .get(&existing)
                    .is_some_and(|view| view.owner == owner && view.kind == "local")
            };
            if !owned_local {
                return Err(ApiError::invalid_argument(
                    "the credential is already in use",
                ));
            }
            existing
        } else {
            crate::server::pair_token::record_direct_computer(
                self,
                owner,
                &credential,
                name.map(str::to_owned),
                workspace,
            )
            .await?
        };

        let label = name
            .map(str::to_owned)
            .unwrap_or_else(|| device_name.clone());
        self.store
            .upsert_p2p_peer(P2pPeer {
                peer_endpoint_id: endpoint_id,
                kind: P2pPeerKind::Computer,
                owner_user_id: owner,
                session_id: None,
                computer_id: Some(computer),
                device_name: label,
                created_at: Timestamp::now(),
                revoked_at: None,
            })
            .await
            .map_err(store_error)?;
        direct_peers_notify().notify_one();
        Ok(computer)
    }

    async fn refuse_kind_conflict(
        &self,
        endpoint_id: &str,
        kind: P2pPeerKind,
    ) -> Result<(), ApiError> {
        if let Some(existing) = self
            .store
            .active_p2p_peers()
            .await
            .map_err(store_error)?
            .into_iter()
            .find(|peer| peer.peer_endpoint_id == endpoint_id && peer.kind != kind)
        {
            let _ = existing;
            return Err(ApiError::invalid_argument(
                "this endpoint is already paired as a different kind of device",
            ));
        }
        Ok(())
    }

    /// Stamps every active Client peer owned by one Account as revoked.
    ///
    /// A Member leaving may have paired Clients that never opened a socket and
    /// are absent from the session fanout; the account-wide stamp closes those
    /// too. The ledger is updated first so the transport withdraws even when
    /// this database write fails.
    pub(crate) async fn revoke_p2p_peers_for_owner(&self, owner: Id) -> Result<(), ApiError> {
        // Expand the Account into its current peers' non-reused Session and
        // Computer ids before stamping. A Member who leaves and rejoins keeps
        // the same local Account id, so the owner id itself must not become a
        // permanent revocation marker.
        let peers = self.store.p2p_peers().await.map_err(store_error)?;
        for peer in peers
            .into_iter()
            .filter(|peer| peer.owner_user_id == owner && peer.revoked_at.is_none())
        {
            if let Some(session) = peer.session_id {
                note_revoked_session(session);
            }
            if let Some(computer) = peer.computer_id {
                note_revoked_computer(computer);
            }
        }
        self.store
            .revoke_p2p_peers_for_owner(owner, Timestamp::now())
            .await
            .map_err(store_error)?;
        Ok(())
    }

    /// Stamps every active Client peer bound to one Session as revoked.
    ///
    /// The in-process ledger is updated before the database write; the P2P
    /// listener filters and disconnects on that ledger even if the store write
    /// fails, and the caller sees the error so it can retry the stamp.
    pub(crate) async fn revoke_p2p_peers_for_session(&self, session: Id) -> Result<(), ApiError> {
        note_revoked_session(session);
        self.store
            .revoke_p2p_peers_for_session(session, Timestamp::now())
            .await
            .map_err(store_error)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
