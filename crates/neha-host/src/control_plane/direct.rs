//! The Control Plane seam for self-hosted direct pairing.
//!
//! A direct pairing code is minted by the running P2P runtime, which owns the
//! Space identity key and the live pairing windows. The Control Plane keeps a
//! narrow async seam to that runtime so authenticated Host clients can ask for
//! one code, follow its state, and renew a paired device's relay grant without
//! depending on the P2P crate.

use std::future::Future;
use std::pin::Pin;
use std::sync::Arc;

use neha::id::Id;

use super::ControlPlane;
use crate::types::HostingError;

/// Which kind of device a direct pairing code authorizes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectPairKind {
    /// A Client device that signs in to the Space.
    Client,
    /// A Remote Local Computer.
    Computer,
}

/// One freshly minted direct connect code.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DirectPairCode {
    /// The `neha-connect/1:` code a device pastes or scans.
    pub code: String,
    /// How long the code stays usable, in seconds.
    pub expires_in: u64,
    /// The opaque handle the minting Account polls for this code's state.
    ///
    /// It is unguessable, reveals nothing about the code, and answers only to
    /// the Account that asked for the code.
    pub pair_id: String,
}

/// Where one direct pairing code stands, for the Account that minted it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DirectPairStatus {
    /// The code's state.
    pub state: DirectPairPhase,
    /// The code's remaining lifetime, in seconds; `0` once it is expired.
    pub expires_in: u64,
}

/// The life of one direct pairing code.
///
/// The state only moves forward: a code waits until a device completes the
/// pairing or it expires unused, and `paired` stays `paired` for as long as
/// the issuer can still ask.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DirectPairPhase {
    /// No device has completed the pairing yet.
    Waiting,
    /// A device completed the pairing.
    Paired,
    /// The code expired before any device completed the pairing.
    Expired,
}

impl DirectPairPhase {
    /// The wire spelling of the state.
    #[must_use]
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Waiting => "waiting",
            Self::Paired => "paired",
            Self::Expired => "expired",
        }
    }
}

/// A fresh relay grant for one paired device.
#[derive(Clone, PartialEq, Eq)]
pub struct DirectRelayGrant {
    /// The `neha-grant/1:` token the device presents to the relay.
    pub relay_token: String,
    /// When the grant stops being accepted, in Unix seconds.
    pub expires_at: u64,
}

impl std::fmt::Debug for DirectRelayGrant {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // The relay token is a way in and never belongs in a log line.
        f.debug_struct("DirectRelayGrant")
            .field("relay_token", &"<redacted>")
            .field("expires_at", &self.expires_at)
            .finish()
    }
}

/// A future returned by [`DirectAccess::issue_code`].
pub type DirectPairFuture<'a> =
    Pin<Box<dyn Future<Output = Result<DirectPairCode, String>> + Send + 'a>>;

/// A future returned by [`DirectAccess::pair_state`]; `None` when the Account
/// has no pairing code under that handle.
pub type DirectPairStateFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<DirectPairStatus>, String>> + Send + 'a>>;

/// A future returned by [`DirectAccess::renew_grant`]; `None` when the relay
/// does not issue signed tickets, so the device keeps its static token.
pub type DirectRenewFuture<'a> =
    Pin<Box<dyn Future<Output = Result<Option<DirectRelayGrant>, String>> + Send + 'a>>;

/// The running direct-access runtime the Control Plane exposes.
pub trait DirectAccess: Send + Sync {
    /// Mints one code for `account`, after checking that the account may pair
    /// a device with this Space.
    fn issue_code<'a>(&'a self, account: Id, kind: DirectPairKind) -> DirectPairFuture<'a>;
    /// Reports the state of the pairing code `account` minted under
    /// `pair_id`, or `None` when no live or recently expired code of that
    /// account answers to the handle.
    fn pair_state<'a>(&'a self, account: Id, pair_id: &'a str) -> DirectPairStateFuture<'a>;
    /// Issues a fresh relay grant for one paired peer, when the deployment's
    /// relay issues signed tickets.
    ///
    /// Deciding who may ask is the caller's job: the route that exposes this
    /// authenticates the peer before it gets here.
    fn renew_grant(&self) -> DirectRenewFuture<'_>;
}

impl ControlPlane {
    /// Installs the direct-access runtime once its endpoint is online.
    ///
    /// Replacing the runtime is allowed so a restarted server can take over
    /// without rebuilding the Control Plane.
    pub fn set_direct_access(&self, access: Arc<dyn DirectAccess>) {
        if let Ok(mut slot) = self.direct_access.write() {
            *slot = Some(access);
        }
    }

    /// Returns whether the direct-access runtime is currently installed.
    #[must_use]
    pub fn direct_access_enabled(&self) -> bool {
        self.direct_access
            .read()
            .ok()
            .is_some_and(|slot| slot.is_some())
    }

    /// Removes the direct-access runtime when the P2P endpoint stops.
    pub fn clear_direct_access(&self) {
        if let Ok(mut slot) = self.direct_access.write() {
            *slot = None;
        }
    }

    /// The installed direct-access runtime, when its endpoint is online.
    fn direct_access(&self) -> Result<Arc<dyn DirectAccess>, HostingError> {
        self.direct_access
            .read()
            .ok()
            .and_then(|slot| slot.clone())
            .ok_or_else(|| HostingError::Unavailable("direct access is not enabled".to_owned()))
    }

    /// Mints one direct pairing code for the signed-in Account.
    ///
    /// Returns an unavailable error when this deployment does not run
    /// `--direct`, and never echoes a rejected account or code.
    pub async fn direct_pair_code(
        &self,
        account: Id,
        kind: DirectPairKind,
    ) -> Result<DirectPairCode, HostingError> {
        self.direct_access()?
            .issue_code(account, kind)
            .await
            .map_err(HostingError::Unavailable)
    }

    /// Reports where the pairing code `account` minted under `pair_id` stands.
    ///
    /// An unknown handle, or one that belongs to another Account, is
    /// `NotFound`: the answer never reveals that someone else's code exists.
    pub async fn direct_pair_state(
        &self,
        account: Id,
        pair_id: &str,
    ) -> Result<DirectPairStatus, HostingError> {
        self.direct_access()?
            .pair_state(account, pair_id)
            .await
            .map_err(HostingError::Unavailable)?
            .ok_or_else(|| HostingError::NotFound("no such pairing code"))
    }

    /// Issues a fresh relay grant for one paired peer, when the deployment's
    /// relay issues signed tickets; `None` when it uses a static token.
    pub async fn direct_renew_grant(&self) -> Result<Option<DirectRelayGrant>, HostingError> {
        self.direct_access()?
            .renew_grant()
            .await
            .map_err(HostingError::Unavailable)
    }
}
