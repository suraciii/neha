//! Space-side state for self-hosted direct pairing.
//!
//! A direct pair writes an auxiliary `p2p_peers` row: one client device or one
//! Remote Local Computer allowed to reach this Space over the P2P transport.
//! The P2P listener itself lives in the deployment runtime; this module owns
//! the persisted authority and the revocation stamps that listener observes.

use super::{ApiError, SpaceServer, identity_error};
use crate::commands::store_error;
use neha::id::Id;
use neha::time::Timestamp;
use neha_record::store::{P2pPeer, P2pPeerKind};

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

    /// Returns every active direct peer, ordered by pairing time.
    pub async fn direct_active_peers(&self) -> Result<Vec<P2pPeer>, ApiError> {
        self.store.active_p2p_peers().await.map_err(store_error)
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
            .map_err(store_error)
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

    /// Stamps every active Client peer bound to one Session as revoked.
    pub(crate) async fn revoke_p2p_peers_for_session(&self, session: Id) {
        if let Err(error) = self
            .store
            .revoke_p2p_peers_for_session(session, Timestamp::now())
            .await
        {
            tracing::warn!(
                target: "neha::p2p",
                event = "p2p.peers.revoke_session.failed",
                error_message = neha::diagnostics::scrub_error(&error.to_string()).as_str(),
                "a revoked Session could not stamp its direct peers"
            );
        }
    }
}
