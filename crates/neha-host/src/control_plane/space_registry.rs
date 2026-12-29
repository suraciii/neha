//! The Control Plane's authority over the offline Space directory.
//!
//! The Deployment runtime opens Spaces and drives their live lifecycle, but
//! every Host-side directory read, Membership, status mutation, and per-Space
//! lock acquisition the runtime makes goes through [`SpaceRegistry`], obtained
//! from [`ControlPlane::spaces`]. The registry owns the typed status vocabulary
//! and the single boundary over [`HostStore`](super::store::HostStore), so runtime code never reaches
//! the Space directory directly.

use neha::id::Id;
use neha::seq::Seq;

use super::ControlPlane;
use super::store::{
    self, HostError, HostSpace, HostSpaceDirectoryLock, HostSpaceInvitation,
    HostSpaceInvitationSummary, HostSpaceLifecycleLock, HostSpaceMember, HostSpaceTransferLock,
    SpaceLeave, SpaceStatus,
};

/// The authoritative handle for one Control Plane's Space directory,
/// Memberships, invitations, and per-Space ordering locks.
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

    /// Returns one Space row by identifier.
    pub async fn space(&self, id: Id) -> Result<Option<HostSpace>, HostError> {
        self.store().space(id).await
    }

    /// Returns one Space row by its unique address.
    pub async fn space_by_address(&self, address: &str) -> Result<Option<HostSpace>, HostError> {
        self.store().space_by_address(address).await
    }

    /// Returns one Space row by its configured custom hostname.
    pub async fn space_by_custom_host(&self, host: &str) -> Result<Option<HostSpace>, HostError> {
        self.store().space_by_custom_host(host).await
    }

    /// Returns every live Space row, including logically deleted Spaces.
    pub async fn all_spaces(&self) -> Result<Vec<HostSpace>, HostError> {
        self.store().all_spaces().await
    }

    /// Returns every Space row, including deleted and retired rows.
    pub async fn all_space_rows(&self) -> Result<Vec<HostSpace>, HostError> {
        self.store().all_space_rows().await
    }

    /// Returns the Spaces in one lifecycle status.
    pub async fn spaces_by_status(&self, status: SpaceStatus) -> Result<Vec<HostSpace>, HostError> {
        self.store().spaces_by_status(status).await
    }

    /// Returns every Space one Account belongs to, including deleted Spaces.
    pub async fn spaces_for_account(&self, account: Id) -> Result<Vec<HostSpace>, HostError> {
        self.store().spaces_for_account(account).await
    }

    /// Returns every Space one Account owns, including deleted Spaces.
    pub async fn spaces_for_owner(&self, account: Id) -> Result<Vec<HostSpace>, HostError> {
        self.store().spaces_for_owner(account).await
    }

    /// Returns every logically deleted Space inside the retention window.
    pub async fn deleted_spaces(&self) -> Result<Vec<HostSpace>, HostError> {
        self.store().deleted_spaces().await
    }

    /// Returns the active Spaces one Account belongs to, in directory order.
    pub async fn account_space_ids(&self, account: Id) -> Result<Vec<Id>, HostError> {
        Ok(self
            .store()
            .spaces_for_account(account)
            .await?
            .into_iter()
            .filter(|space| space.status == SpaceStatus::Active && space.deleted_at.is_none())
            .map(|space| space.id)
            .collect())
    }

    /// Returns every taken Space address, including sealed legacy addresses.
    pub async fn addresses(&self) -> Result<Vec<String>, HostError> {
        self.store().addresses().await
    }

    /// Returns how many active Spaces use a custom domain.
    pub async fn count_custom_host_spaces(&self) -> Result<u64, HostError> {
        self.store().count_custom_host_spaces().await
    }

    /// Returns the reason non-default compute pools must wait for the rollout
    /// contract, when one is pending.
    pub async fn compute_pool_allocation_blocker(&self) -> Result<Option<String>, HostError> {
        self.store().compute_pool_allocation_blocker().await
    }

    /// Returns the cached role of one Account in one Space.
    pub async fn space_role(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<Option<String>, HostError> {
        self.store().space_role(space_id, account_id).await
    }

    /// Returns one Account's current Membership role in one Space.
    pub async fn space_membership(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<Option<String>, HostError> {
        self.store().space_membership(space_id, account_id).await
    }

    /// Returns whether a Membership row exists, including one already left.
    pub async fn space_membership_exists(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<bool, HostError> {
        self.store()
            .space_membership_exists(space_id, account_id)
            .await
    }

    /// Returns whether one Account still has a current Membership row,
    /// including a frozen Account whose Membership is otherwise inactive.
    pub async fn space_member_present(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<bool, HostError> {
        self.store()
            .space_member_present(space_id, account_id)
            .await
    }

    /// Returns whether one Account still belongs to one active Space.
    pub async fn space_member_active(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<bool, HostError> {
        self.store().space_member_active(space_id, account_id).await
    }

    /// Returns the active Members of one Space, Owner first.
    pub async fn space_members(&self, space_id: Id) -> Result<Vec<HostSpaceMember>, HostError> {
        self.store().space_members(space_id).await
    }

    /// Returns every Account that belongs to one Space.
    pub async fn space_member_accounts(&self, space_id: Id) -> Result<Vec<Id>, HostError> {
        self.store().space_member_accounts(space_id).await
    }

    /// Resolves whether the Member a Space subject names is active.
    ///
    /// The indexed `(space_id, subject)` lookup is authoritative; pre-upgrade
    /// Spaces with `NULL` subjects are backfilled once and the lookup is retried
    /// even when another task won the backfill race.
    pub async fn member_active_by_subject(
        &self,
        space_id: Id,
        subject: &str,
    ) -> Result<bool, HostError> {
        if let Some(active) = self
            .store()
            .member_active_by_subject(space_id, subject)
            .await?
        {
            return Ok(active);
        }
        let _ = self
            .control_plane
            .ensure_space_member_subjects(space_id)
            .await?;
        Ok(self
            .store()
            .member_active_by_subject(space_id, subject)
            .await?
            .unwrap_or(false))
    }

    /// Returns the generation of a leave whose cleanup is still pending.
    pub async fn pending_member_cleanup_generation(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<Option<i64>, HostError> {
        self.store()
            .pending_member_cleanup_generation(space_id, account_id)
            .await
    }

    /// Returns the Members whose Space-side cleanup is still pending, with the
    /// Membership generation each leave closed.
    pub async fn pending_space_member_cleanups(
        &self,
        space_id: Id,
    ) -> Result<Vec<(Id, i64)>, HostError> {
        self.store().pending_space_member_cleanups(space_id).await
    }

    /// Returns the active Spaces that still owe a Member cleanup.
    pub async fn spaces_with_pending_member_cleanups(&self) -> Result<Vec<Id>, HostError> {
        self.store().spaces_with_pending_member_cleanups().await
    }

    /// Returns one Space invitation by identifier, without its bearer token.
    pub async fn space_invitation_by_id(
        &self,
        invitation_id: Id,
    ) -> Result<Option<HostSpaceInvitation>, HostError> {
        self.store().space_invitation_by_id(invitation_id).await
    }

    /// Returns the stored digest of one invitation's bearer token.
    pub async fn space_invitation_token_hash(
        &self,
        invitation_id: Id,
    ) -> Result<Option<[u8; 32]>, HostError> {
        self.store()
            .space_invitation_token_hash(invitation_id)
            .await
    }

    /// Returns one Space's invitation metadata, newest first.
    pub async fn list_space_invitations(
        &self,
        space_id: Id,
    ) -> Result<Vec<HostSpaceInvitationSummary>, HostError> {
        self.store().list_space_invitations(space_id).await
    }

    /// Acquires one Space's lifecycle advisory lock.
    ///
    /// The returned guard owns its database transaction, so it stays `'static`
    /// across `timeout` and nested business-pool queries. PostgreSQL grants it
    /// on the dedicated directory lock pool and it can be upgraded in place to
    /// the transfer and directory locks.
    pub async fn lock_lifecycle(&self, space_id: Id) -> Result<HostSpaceLifecycleLock, HostError> {
        self.store().lock_space_lifecycle(space_id).await
    }

    /// Acquires one Space's ownership-transfer advisory lock.
    pub async fn lock_transfer(&self, space_id: Id) -> Result<HostSpaceTransferLock, HostError> {
        self.store().lock_space_transfer(space_id).await
    }

    /// Acquires one Space's directory reconciliation advisory lock.
    pub async fn lock_directory(&self, space_id: Id) -> Result<HostSpaceDirectoryLock, HostError> {
        self.store().lock_space_directory(space_id).await
    }

    /// Upgrades a held transfer lock into the directory lock on the same
    /// database transaction.
    pub async fn upgrade_transfer_to_directory_lock(
        &self,
        lock: HostSpaceTransferLock,
        space_id: Id,
    ) -> Result<HostSpaceDirectoryLock, HostError> {
        self.store()
            .upgrade_transfer_to_directory_lock(lock, space_id)
            .await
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::control_plane::test_support::ControlPlaneFixture;

    #[tokio::test]
    async fn member_activity_follows_the_subject_index() {
        let fixture = ControlPlaneFixture::hosted_multi_space().await;
        let owner = fixture
            .create_account("owner@example.com", "Owner", false)
            .await;
        let member = fixture
            .create_account("member@example.com", "Member", false)
            .await;
        let space = fixture
            .control
            .spaces()
            .reserve_space_in_pool(
                Id::new(),
                "space-one",
                "Space One",
                owner.id,
                10,
                None,
                &crate::default_compute_pool(),
            )
            .await
            .expect("the Space reservation");
        fixture
            .control
            .spaces()
            .activate_space(space.id)
            .await
            .expect("the Space activation");
        fixture
            .control
            .spaces()
            .add_space_member(space.id, member.id)
            .await
            .expect("the Membership");
        let subject = fixture.control.subject(space.id, member.id);

        assert!(
            fixture
                .control
                .spaces()
                .member_active_by_subject(space.id, &subject)
                .await
                .expect("the active lookup")
        );
        assert!(
            !fixture
                .control
                .spaces()
                .member_active_by_subject(space.id, "unknown-subject")
                .await
                .expect("the unknown lookup")
        );
        fixture
            .control
            .spaces()
            .remove_space_member(space.id, member.id)
            .await
            .expect("the Member removal");
        assert!(
            !fixture
                .control
                .spaces()
                .member_active_by_subject(space.id, &subject)
                .await
                .expect("the removed lookup")
        );
    }
}
