//! The Control Plane seam for self-hosted direct pairing.
//!
//! A direct pairing code is minted by the running P2P runtime, which owns the
//! Space identity key and the live pairing windows. The Control Plane keeps a
//! narrow async seam to that runtime so authenticated Host clients can ask for
//! one code without depending on the P2P crate.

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
}

/// A future returned by [`DirectAccess::issue_code`].
pub type DirectPairFuture<'a> =
    Pin<Box<dyn Future<Output = Result<DirectPairCode, String>> + Send + 'a>>;

/// The running direct-access runtime the Control Plane exposes.
pub trait DirectAccess: Send + Sync {
    /// Mints one code for `account`, after checking that the account may pair
    /// a device with this Space.
    fn issue_code<'a>(&'a self, account: Id, kind: DirectPairKind) -> DirectPairFuture<'a>;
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

    /// Mints one direct pairing code for the signed-in Account.
    ///
    /// Returns an unavailable error when this deployment does not run
    /// `--direct`, and never echoes a rejected account or code.
    pub async fn direct_pair_code(
        &self,
        account: Id,
        kind: DirectPairKind,
    ) -> Result<DirectPairCode, HostingError> {
        let access = self
            .direct_access
            .read()
            .ok()
            .and_then(|slot| slot.clone())
            .ok_or_else(|| HostingError::Unavailable("direct access is not enabled".to_owned()))?;
        access
            .issue_code(account, kind)
            .await
            .map_err(HostingError::Unavailable)
    }
}
