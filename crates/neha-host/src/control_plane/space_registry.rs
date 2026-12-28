//! The Control Plane's authority over the offline Space directory.
//!
//! The Deployment runtime opens Spaces and drives their live lifecycle, but
//! every Host-side directory, Membership, and status mutation the runtime makes
//! goes through [`SpaceRegistry`], obtained from [`ControlPlane::spaces`]. The
//! registry owns the typed status vocabulary and the single write boundary over
//! [`HostStore`], so runtime code never writes the Space directory directly.

use neha::id::Id;
use neha::seq::Seq;

use super::ControlPlane;
use super::store::{self, HostError, HostSpace, HostSpaceDirectoryLock, SpaceLeave, SpaceStatus};

/// The authoritative write handle for one Control Plane's Space directory.
pub struct SpaceRegistry<'a> {
    control_plane: &'a ControlPlane,
}

impl<'a> SpaceRegistry<'a> {
    pub(crate) const fn new(control_plane: &'a ControlPlane) -> Self {
        Self { control_plane }
    }

    fn store(&self) -> &'a store::HostStore {
        &self.control_plane.store
    }

    /// Reserves a Space row in an explicit compute pool, checking quota.
    #[allow(clippy::too_many_arguments)]
    pub async fn reserve_space_in_pool(
        &self,
        id: Id,
        address: &str,
        name: &str,
        owner: Id,
        quota: u32,
        deployment_max: Option<u32>,
        compute_pool: &str,
    ) -> Result<HostSpace, HostError> {
        self.store()
            .reserve_space_in_pool(
                id,
                address,
                name,
                owner,
                quota,
                deployment_max,
                compute_pool,
            )
            .await
    }

    /// Reserves a Space in the least-loaded configured compute pool.
    #[allow(clippy::too_many_arguments)]
    pub async fn reserve_space_in_least_loaded_pool(
        &self,
        id: Id,
        address: &str,
        name: &str,
        owner: Id,
        quota: u32,
        deployment_max: Option<u32>,
        compute_pools: &[String],
    ) -> Result<HostSpace, HostError> {
        self.store()
            .reserve_space_in_least_loaded_pool(
                id,
                address,
                name,
                owner,
                quota,
                deployment_max,
                compute_pools,
            )
            .await
    }

    /// Reserves a Space in the least-loaded compute pool with a custom host.
    #[allow(clippy::too_many_arguments)]
    pub async fn reserve_space_in_least_loaded_pool_with_host(
        &self,
        id: Id,
        address: &str,
        custom_host: Option<&str>,
        name: &str,
        owner: Id,
        quota: u32,
        deployment_max: Option<u32>,
        compute_pools: &[String],
    ) -> Result<HostSpace, HostError> {
        self.store()
            .reserve_space_in_least_loaded_pool_with_host(
                id,
                address,
                custom_host,
                name,
                owner,
                quota,
                deployment_max,
                compute_pools,
            )
            .await
    }

    /// Refreshes a creating Space's reservation timestamp.
    pub async fn touch_creating_space(&self, id: Id, now: i64) -> Result<(), HostError> {
        self.store().touch_creating_space(id, now).await
    }

    /// Forgets a reserved but never activated Space row.
    pub async fn forget_space(&self, id: Id) -> Result<(), HostError> {
        self.store().forget_space(id).await
    }

    /// Marks a reserved Space active.
    pub async fn activate_space(&self, id: Id) -> Result<(), HostError> {
        self.store().activate_space(id).await
    }

    /// Renames one Space its Owner owns.
    pub async fn rename_space(&self, id: Id, owner: Id, name: &str) -> Result<(), HostError> {
        self.store().rename_space(id, owner, name).await
    }

    /// Sets one Space's status, returning whether the Space exists.
    pub async fn set_space_status(&self, id: Id, status: SpaceStatus) -> Result<bool, HostError> {
        self.store().set_space_status(id, status).await
    }

    /// Sets or clears one Space's custom domain.
    pub async fn set_space_custom_host(
        &self,
        id: Id,
        custom_host: Option<&str>,
    ) -> Result<HostSpace, HostError> {
        self.store().set_space_custom_host(id, custom_host).await
    }

    /// Logically deletes one Space and reserves its address until release.
    pub async fn delete_space(
        &self,
        id: Id,
        owner: Id,
        expected_name: &str,
        now: i64,
    ) -> Result<HostSpace, HostError> {
        self.store()
            .delete_space(id, owner, expected_name, now)
            .await
    }

    /// Deletes one logically deleted Space row after its directory is gone.
    pub async fn delete_space_row(&self, id: Id) -> Result<(), HostError> {
        self.store().delete_space_row(id).await
    }

    /// Restores one retained deleted Space inside its retention window.
    pub async fn restore_deleted_space(&self, id: Id) -> Result<HostSpace, HostError> {
        self.store().restore_deleted_space(id).await
    }

    /// Adds an active Account as a Member of an active Space.
    pub async fn add_space_member(&self, space_id: Id, account_id: Id) -> Result<bool, HostError> {
        self.store().add_space_member(space_id, account_id).await
    }

    /// Marks a non-Owner Membership removed and revokes its Space credentials.
    pub async fn remove_space_member(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<SpaceLeave, HostError> {
        self.store().remove_space_member(space_id, account_id).await
    }

    /// Marks a non-Owner Membership left and revokes its Space credentials.
    pub async fn leave_space(&self, space_id: Id, account_id: Id) -> Result<SpaceLeave, HostError> {
        self.store().leave_space(space_id, account_id).await
    }

    /// Marks the Space-side disposal for one left Membership complete.
    pub async fn complete_space_member_cleanup(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<(), HostError> {
        self.store()
            .complete_space_member_cleanup(space_id, account_id)
            .await
    }

    /// Writes one directory in the transaction that already owns its Space lock.
    pub async fn apply_space_directory_locked(
        &self,
        lock: HostSpaceDirectoryLock,
        space_id: Id,
        owner: Id,
        roles: &[(Id, &str)],
        operator_owner: Option<Id>,
        synced_seq: Option<Seq>,
    ) -> Result<(), HostError> {
        self.store()
            .apply_space_directory_locked(lock, space_id, owner, roles, operator_owner, synced_seq)
            .await
    }

    /// Reconciles one directory and commits a departure under the held lock.
    #[allow(clippy::too_many_arguments)]
    pub async fn sync_and_depart_space_member_locked(
        &self,
        lock: HostSpaceDirectoryLock,
        space_id: Id,
        owner: Id,
        roles: &[(Id, &str)],
        operator_owner: Option<Id>,
        synced_seq: Option<Seq>,
        caller_id: Option<Id>,
        target_id: Id,
        self_leave: bool,
    ) -> Result<store::DepartLockedOutcome, HostError> {
        self.store()
            .sync_and_depart_space_member_locked(
                lock,
                space_id,
                owner,
                roles,
                operator_owner,
                synced_seq,
                caller_id,
                target_id,
                self_leave,
            )
            .await
    }
}
