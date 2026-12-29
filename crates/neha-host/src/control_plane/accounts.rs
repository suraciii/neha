//! The Control Plane's Account directory: Accounts, deployment-level account
//! policy, and the initial Owner setup token.
//!
//! Production callers read Accounts through [`AccountDirectory`]; the raw
//! [`HostStore`](super::store::HostStore) stays inside `neha-host`.

use neha::id::Id;

use super::recovery::{SetupTokenKind, SetupTokenState, ensure_setup_token};
use super::store::{HostAccount, HostDeploymentConfig, HostError, HostStore};
use super::{ControlPlane, HostingError};

/// The authoritative Account directory of one Control Plane.
pub struct AccountDirectory<'a> {
    control_plane: &'a ControlPlane,
}

impl<'a> AccountDirectory<'a> {
    pub(crate) const fn new(control_plane: &'a ControlPlane) -> Self {
        Self { control_plane }
    }

    fn store(&self) -> &'a HostStore {
        &self.control_plane.store
    }

    /// Returns one Account by identifier.
    pub async fn account(&self, id: Id) -> Result<Option<HostAccount>, HostError> {
        self.store().account(id).await
    }

    /// Returns whether the deployment has its first Account.
    pub async fn has_accounts(&self) -> Result<bool, HostError> {
        self.store().has_accounts().await
    }

    /// Returns the Account that holds the deployment Operator role, if any.
    pub async fn operator_account(&self) -> Result<Option<HostAccount>, HostError> {
        self.store().operator_account().await
    }

    /// Returns the Accounts that have a confirmed Authenticator, for Operator
    /// views of Account security state.
    pub async fn confirmed_authenticators(&self) -> Result<Vec<Id>, HostError> {
        self.store().confirmed_authenticators().await
    }

    /// Returns the deployment-wide admission and billing configuration that
    /// governs Accounts.
    pub async fn deployment_config(&self) -> Result<HostDeploymentConfig, HostError> {
        self.store().deployment_config().await
    }

    /// Ensures an uninitialized deployment has one active one-time setup token.
    ///
    /// Reuses the persisted token under the deployment root unless `rotate`
    /// requests a fresh one, and delegates the token rules to the same recovery
    /// path the offline CLI uses.
    pub async fn ensure_setup_token(
        &self,
        kind: SetupTokenKind,
        explicit_token: Option<&str>,
        rotate: bool,
        allow_overwrite_active: bool,
    ) -> Result<SetupTokenState, HostingError> {
        ensure_setup_token(
            self.store(),
            &self.control_plane.config.root,
            kind,
            explicit_token,
            rotate,
            allow_overwrite_active,
        )
        .await
    }
}
