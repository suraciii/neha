//! Unified Space directory, Membership, Space invitation, and cross-Host lock
//! persistence on [`HostStore`].
//!
//! Every query runs through [`neha_sql::db::Sql`] and
//! [`neha_sql::db::DbExec`] against the shared `host_*` and `space_*` tables
//! so SQLite and PostgreSQL execute the same contracts.
//!
//! This module owns Space directory rows and their lifecycle. Membership and
//! directory synchronization live in [`members`], invitation issuance and
//! acceptance in [`invitations`], and cross-Host locks in [`locks`].

use neha::id::Id;
use neha::time::Timestamp;
use neha_sql::db::{DbExec, LockKey, Sql, is_unique_violation};
#[cfg(feature = "postgres")]
use sqlx::Row as _;

#[cfg(feature = "postgres")]
use super::StorePool;
use super::rows::space_from_row;
use super::{
    DEFAULT_COMPUTE_POOL, DELETED_SPACE_RETENTION, HostError, HostSpace, HostStore, SpaceStatus,
    valid_compute_pool,
};

mod invitations;
mod locks;
mod members;

/// The columns every `HostSpace` read expects.
const SPACE_COLUMNS: &str = "id, address, custom_host, name, owner_account_id, status, created_at, \
     deleted_at, directory_synced_seq, compute_pool";

fn push_select_spaces(q: &mut Sql<'_>) {
    q.push("SELECT ")
        .push(SPACE_COLUMNS)
        .push(" FROM host_spaces");
}

impl HostStore {
    // -------------------------------------------------------------------------
    // Spaces CRUD & lifecycle
    // -------------------------------------------------------------------------

    /// Returns the Space one address names.
    pub async fn space_by_address(&self, address: &str) -> Result<Option<HostSpace>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_spaces(&mut q);
        q.push(" WHERE address = ").bind(address);
        let row = exec.fetch_optional(q).await?;
        row.as_ref()
            .map(space_from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Returns the Space one canonical custom hostname names.
    pub async fn space_by_custom_host(&self, host: &str) -> Result<Option<HostSpace>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_spaces(&mut q);
        q.push(" WHERE custom_host = ").bind(host);
        let row = exec.fetch_optional(q).await?;
        row.as_ref()
            .map(space_from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Counts non-deleted Spaces that currently have a custom domain configured.
    pub async fn count_custom_host_spaces(&self) -> Result<u64, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT COUNT(*) FROM host_spaces \
             WHERE custom_host IS NOT NULL AND deleted_at IS NULL AND status != 'deleted'",
        );
        let count = exec.fetch_i64(q).await?;
        Ok(u64::try_from(count).unwrap_or(0))
    }

    /// Returns every Space address, for an address suggestion.
    pub async fn addresses(&self) -> Result<Vec<String>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT address FROM host_spaces UNION SELECT address FROM sealed_addresses");
        let rows = exec.fetch_all(q).await?;
        rows.into_iter().map(|row| Ok(row.col_str(0)?)).collect()
    }

    /// Returns every Space that has not been deleted, whatever its state.
    pub async fn all_spaces(&self) -> Result<Vec<HostSpace>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_spaces(&mut q);
        q.push(" WHERE deleted_at IS NULL AND status != 'deleted' ORDER BY created_at");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(space_from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Returns every Space row, including deleted rows, for layout validation.
    pub async fn all_space_rows(&self) -> Result<Vec<HostSpace>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_spaces(&mut q);
        q.push(" ORDER BY created_at");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(space_from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Returns the Spaces in one state.
    pub async fn spaces_by_status(&self, status: SpaceStatus) -> Result<Vec<HostSpace>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_spaces(&mut q);
        q.push(" WHERE status = ")
            .bind(status.as_str())
            .push(" ORDER BY created_at");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(space_from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Refreshes a `creating` Space's reservation timestamp so long-running
    /// imports are not mistaken for abandoned creates by another Pod's sweep.
    pub async fn touch_creating_space(&self, id: Id, now: i64) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            let mut update = exec.sql();
            update
                .push("UPDATE host_spaces SET created_at = ")
                .bind(now)
                .push(" WHERE id = ")
                .bind(id)
                .push(" AND status = 'creating'");
            exec.execute(update).await?;
            Ok::<(), HostError>(())
        }
        .await;
        match result {
            Ok(()) => {
                tx.commit().await?;
                Ok(())
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Forgets a Space row a failed create reserved.
    pub async fn forget_space(&self, id: Id) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            let mut del_space = exec.sql();
            del_space
                .push("DELETE FROM host_spaces WHERE id = ")
                .bind(id)
                .push(" AND status = 'creating'");
            if exec.execute(del_space).await? == 0 {
                return Ok::<(), HostError>(());
            }
            let mut del_members = exec.sql();
            del_members
                .push("DELETE FROM space_members WHERE space_id = ")
                .bind(id);
            exec.execute(del_members).await?;

            let mut del_invitations = exec.sql();
            del_invitations
                .push("DELETE FROM space_invitations WHERE space_id = ")
                .bind(id);
            exec.execute(del_invitations).await?;
            Ok(())
        }
        .await;
        match result {
            Ok(()) => {
                tx.commit().await?;
                Ok(())
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Returns one Space by identifier.
    pub async fn space(&self, id: Id) -> Result<Option<HostSpace>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_spaces(&mut q);
        q.push(" WHERE id = ").bind(id);
        let row = exec.fetch_optional(q).await?;
        row.as_ref()
            .map(space_from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Deletes one Space logically and reserves its address until release.
    pub async fn delete_space(
        &self,
        id: Id,
        owner: Id,
        expected_name: &str,
        now: i64,
    ) -> Result<HostSpace, HostError> {
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            let mut select = exec.sql();
            push_select_spaces(&mut select);
            select.push(" WHERE id = ").bind(id);
            let row = exec
                .fetch_optional(select)
                .await?
                .ok_or(HostError::SpaceNotFound)?;
            let mut space = space_from_row(&row)?;
            if space.deleted_at.is_some() || !space.status.is_administrable() {
                return Err(HostError::SpaceNotFound);
            }
            if space.owner_account_id != owner {
                return Err(HostError::SpaceNotFound);
            }
            if expected_name.is_empty() || space.name != expected_name {
                return Err(HostError::ConfirmationMismatch);
            }
            let mut update = exec.sql();
            update
                .push("UPDATE host_spaces SET status = 'deleted', deleted_at = ")
                .bind(now)
                .push(", directory_synced_seq = NULL WHERE id = ")
                .bind(id)
                .push(" AND owner_account_id = ")
                .bind(owner)
                .push(" AND deleted_at IS NULL AND status IN ('active', 'disabled')");
            if exec.execute(update).await? == 0 {
                return Err(HostError::SpaceNotFound);
            }
            let mut seal = exec.sql();
            seal.push("INSERT INTO sealed_addresses (address, sealed_at) VALUES (")
                .bind(space.address.as_str())
                .push(", ")
                .bind(now)
                .push(") ON CONFLICT (address) DO NOTHING");
            exec.execute(seal).await?;
            super::push_relay::delete_push_relay_channels_for_space(&mut exec, id).await?;
            space.status = SpaceStatus::Deleted;
            space.deleted_at = Some(now);
            space.directory_synced_seq = None;
            Ok(space)
        }
        .await;
        match result {
            Ok(space) => {
                tx.commit().await?;
                Ok(space)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Restores a logically deleted Space inside its seven-day retention
    /// period and revokes every host credential that could admit someone to it.
    /// The address reservation remains: the Space row still owns the address.
    pub async fn restore_deleted_space(&self, id: Id) -> Result<HostSpace, HostError> {
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            let now = Timestamp::now().as_microseconds();
            let retention = i64::try_from(DELETED_SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX);
            let cutoff = now.saturating_sub(retention);
            let mut select = exec.sql();
            push_select_spaces(&mut select);
            select
                .push(" WHERE id = ")
                .bind(id)
                .push(" AND status = 'deleted' AND deleted_at IS NOT NULL AND deleted_at > ")
                .bind(cutoff);
            let row = exec
                .fetch_optional(select)
                .await?
                .ok_or(HostError::SpaceNotFound)?;
            let mut space = space_from_row(&row)?;
            if let Some(deleted_at) = space.deleted_at {
                // Older builds marked every pending Member cleanup complete
                // when the Space was deleted. Those resources were never
                // disposed of, so restore them to the pending set.
                let mut reopen = exec.sql();
                reopen
                    .push(
                        "UPDATE space_members SET cleanup_completed_at = NULL \
                         WHERE space_id = ",
                    )
                    .bind(id)
                    .push(
                        " AND left_at IS NOT NULL AND cleanup_completed_at IS NOT NULL \
                          AND cleanup_completed_at >= ",
                    )
                    .bind(deleted_at);
                exec.execute(reopen).await?;
            }
            let mut update = exec.sql();
            update
                .push(
                    "UPDATE host_spaces SET status = 'active', deleted_at = NULL, \
                                            directory_synced_seq = NULL \
                     WHERE id = ",
                )
                .bind(id)
                .push(" AND status = 'deleted' AND deleted_at IS NOT NULL AND deleted_at > ")
                .bind(cutoff);
            if exec.execute(update).await? == 0 {
                return Err(HostError::SpaceNotFound);
            }
            // These credentials belong to the deleted generation. Root Account
            // Sessions and every other Space's credentials stay untouched.
            let mut del_sessions = exec.sql();
            del_sessions
                .push("DELETE FROM space_sessions WHERE space_id = ")
                .bind(id);
            exec.execute(del_sessions).await?;

            let mut del_handoffs = exec.sql();
            del_handoffs
                .push("DELETE FROM handoffs WHERE space_id = ")
                .bind(id);
            exec.execute(del_handoffs).await?;

            let mut del_invitations = exec.sql();
            del_invitations
                .push("DELETE FROM space_invitations WHERE space_id = ")
                .bind(id);
            exec.execute(del_invitations).await?;
            super::push_relay::delete_push_relay_channels_for_space(&mut exec, id).await?;

            space.status = SpaceStatus::Active;
            space.deleted_at = None;
            space.directory_synced_seq = None;
            Ok(space)
        }
        .await;
        match result {
            Ok(space) => {
                tx.commit().await?;
                Ok(space)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Releases only the sealed-address row. A retained Space row still owns
    /// its address, so removing this row never makes that address reusable.
    /// Returns false when no reservation exists.
    pub async fn release_sealed_address(&self, address: &str) -> Result<bool, HostError> {
        let mut tx = self.begin_write().await?;
        let released = {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("DELETE FROM sealed_addresses WHERE address = ")
                .bind(address);
            exec.execute(q).await?
        };
        tx.commit().await?;
        Ok(released > 0)
    }

    /// Returns retained deleted Spaces, newest deletion first.
    pub async fn deleted_spaces(&self) -> Result<Vec<HostSpace>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_spaces(&mut q);
        q.push(
            " WHERE status = 'deleted' AND deleted_at IS NOT NULL \
              ORDER BY deleted_at DESC, id DESC",
        );
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(space_from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Returns deleted Spaces whose cold-retention period ended. The caller
    /// removes each directory before calling `delete_space_row`.
    pub async fn purge_deleted_spaces(&self, before: i64) -> Result<Vec<(Id, String)>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT id, address FROM host_spaces \
             WHERE deleted_at IS NOT NULL AND deleted_at <= ",
        )
        .bind(before)
        .push(" ORDER BY deleted_at, id");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(|row| {
                let id = row
                    .get_str("id")?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad Space id".to_owned()))?;
                Ok((id, row.get_str("address")?))
            })
            .collect()
    }

    /// Deletes one logically deleted Space row after its directory is gone.
    /// The address reservation deliberately remains.
    pub async fn delete_space_row(&self, id: Id) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("DELETE FROM host_spaces WHERE id = ")
                .bind(id)
                .push(" AND deleted_at IS NOT NULL");
            exec.execute(q).await?;
            super::push_relay::delete_push_relay_channels_for_space(&mut exec, id).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Inserts one reserved Space row and its Owner Membership inside the
    /// caller's transaction.
    ///
    /// Both create paths share this body; each caller keeps its own locking,
    /// quota checks, and transaction boundary. Every `host_spaces` unique
    /// violation is an address take, while a `space_members` failure propagates.
    #[allow(clippy::too_many_arguments)]
    async fn insert_space_row(
        &self,
        exec: &mut DbExec<'_>,
        id: Id,
        address: &str,
        custom_host: Option<&str>,
        name: &str,
        owner: Id,
        created_at: i64,
        compute_pool: &str,
    ) -> Result<HostSpace, HostError> {
        if !valid_compute_pool(compute_pool) {
            return Err(HostError::Invalid(format!(
                "invalid compute pool name {compute_pool:?}"
            )));
        }
        if sealed_address_in(exec, address).await? {
            return Err(HostError::AddressTaken);
        }
        if let Some(host) = custom_host {
            let mut check = exec.sql();
            check
                .push("SELECT 1 FROM host_spaces WHERE custom_host = ")
                .bind(host)
                .push(" LIMIT 1");
            if exec.fetch_optional(check).await?.is_some() {
                return Err(HostError::CustomHostTaken);
            }
        }
        let mut insert_space = exec.sql();
        insert_space
            .insert_unscoped("host_spaces")
            .col("id", id)
            .col("address", address)
            .col("custom_host", custom_host)
            .col("name", name)
            .col("owner_account_id", owner)
            .col("status", SpaceStatus::Creating.as_str())
            .col("created_at", created_at)
            .col("compute_pool", compute_pool)
            .finish();
        if let Err(error) = exec.execute(insert_space).await {
            if is_unique_violation(&error) {
                let is_custom_host = custom_host.is_some()
                    && error.as_database_error().is_some_and(|db_err| {
                        db_err.constraint() == Some("host_spaces_custom_host")
                            || db_err.message().contains("custom_host")
                    });
                if is_custom_host {
                    return Err(HostError::CustomHostTaken);
                }
                return Err(HostError::AddressTaken);
            }
            return Err(error.into());
        }
        let subject = self.subject_for(id, owner);
        let mut insert_member = exec.sql();
        insert_member
            .insert_unscoped("space_members")
            .col("space_id", id)
            .col("account_id", owner)
            .col("role", "owner")
            .col("created_at", created_at)
            .col("subject", subject.as_deref())
            .finish();
        exec.execute(insert_member).await?;

        Ok(HostSpace {
            id,
            address: address.to_owned(),
            custom_host: custom_host.map(str::to_owned),
            name: name.to_owned(),
            owner_account_id: owner,
            status: SpaceStatus::Creating,
            created_at,
            deleted_at: None,
            directory_synced_seq: None,
            compute_pool: compute_pool.to_owned(),
        })
    }

    /// Reserves a Space row before its home is made.
    pub async fn insert_space(
        &self,
        id: Id,
        address: &str,
        name: &str,
        owner: Id,
    ) -> Result<HostSpace, HostError> {
        self.insert_space_in_pool(id, address, name, owner, DEFAULT_COMPUTE_POOL)
            .await
    }

    /// Reserves a Space row in an explicit compute pool before its home is made.
    pub async fn insert_space_in_pool(
        &self,
        id: Id,
        address: &str,
        name: &str,
        owner: Id,
        compute_pool: &str,
    ) -> Result<HostSpace, HostError> {
        let created_at = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            self.insert_space_row(
                &mut exec,
                id,
                address,
                None,
                name,
                owner,
                created_at,
                compute_pool,
            )
            .await
        }
        .await;
        match result {
            Ok(space) => {
                tx.commit().await?;
                Ok(space)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Reserves a Space row, checking the Account's quota under the write lock.
    ///
    /// Two creates that both read the last free slot cannot both insert: the
    /// quota check and the insert share one write transaction serialized on the
    /// owner row and deployment capacity lock.
    pub async fn reserve_space(
        &self,
        id: Id,
        address: &str,
        name: &str,
        owner: Id,
        quota: u32,
        deployment_max: Option<u32>,
    ) -> Result<HostSpace, HostError> {
        self.reserve_space_in_pool(
            id,
            address,
            name,
            owner,
            quota,
            deployment_max,
            DEFAULT_COMPUTE_POOL,
        )
        .await
    }

    /// Reserves a Space row in an explicit compute pool, checking the Account's
    /// quota under the write lock.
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
        if !valid_compute_pool(compute_pool) {
            return Err(HostError::Invalid(format!(
                "invalid compute pool name {compute_pool:?}"
            )));
        }
        let created_at = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            // One lock order for every reservation path: the owner row first,
            // then the deployment capacity lock.
            self.lock_space_owner(&mut exec, owner).await?;
            if deployment_max.is_some() {
                exec.lock(LockKey::HostCapacity).await?;
            }
            self.check_space_limits(&mut exec, owner, quota, deployment_max)
                .await?;
            self.insert_space_row(
                &mut exec,
                id,
                address,
                None,
                name,
                owner,
                created_at,
                compute_pool,
            )
            .await
        }
        .await;
        match result {
            Ok(space) => {
                tx.commit().await?;
                Ok(space)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Reserves a Space in the least-loaded of `compute_pools`, atomically.
    ///
    /// The counts and the insert share one write transaction serialized on the
    /// deployment capacity advisory lock, so concurrent Hosts cannot both pick
    /// a pool from a stale count. Equal loads go to the earlier configured
    /// pool, which makes repeated creates rotate deterministically.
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
        self.reserve_space_in_least_loaded_pool_with_host(
            id,
            address,
            None,
            name,
            owner,
            quota,
            deployment_max,
            compute_pools,
        )
        .await
    }

    /// Reserves a Space in the least-loaded of `compute_pools`, optionally
    /// assigning an Operator-configured custom hostname, atomically.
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
        if compute_pools.is_empty() {
            return Err(HostError::Invalid(
                "at least one compute pool is required".to_owned(),
            ));
        }
        if let Some(invalid) = compute_pools.iter().find(|pool| !valid_compute_pool(pool)) {
            return Err(HostError::Invalid(format!(
                "invalid compute pool name {invalid:?}"
            )));
        }
        let created_at = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            // Same lock order as every other reservation path: the owner row
            // first, then the deployment capacity lock that serializes both
            // the quota check and the least-loaded selection.
            self.lock_space_owner(&mut exec, owner).await?;
            exec.lock(LockKey::HostCapacity).await?;
            self.check_space_limits(&mut exec, owner, quota, deployment_max)
                .await?;
            let mut selected = compute_pools[0].clone();
            let mut selected_load = i64::MAX;
            for pool in compute_pools {
                let mut count = exec.sql();
                count.push(
                    "SELECT COUNT(*) FROM host_spaces WHERE deleted_at IS NULL \
                     AND status IN ('active', 'creating', 'disabled') AND compute_pool = ",
                );
                count.bind(pool);
                let load = exec.fetch_i64(count).await?;
                if load < selected_load {
                    selected = pool.clone();
                    selected_load = load;
                }
            }
            self.insert_space_row(
                &mut exec,
                id,
                address,
                custom_host,
                name,
                owner,
                created_at,
                &selected,
            )
            .await
        }
        .await;
        match result {
            Ok(space) => {
                tx.commit().await?;
                Ok(space)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Takes the Account row lock every Space reservation acquires first.
    async fn lock_space_owner(&self, exec: &mut DbExec<'_>, owner: Id) -> Result<(), HostError> {
        let mut lock_owner = exec.sql();
        lock_owner
            .push("SELECT id FROM host_accounts WHERE id = ")
            .bind(owner)
            .for_update();
        exec.fetch_optional(lock_owner).await?;
        Ok(())
    }

    /// Checks the Account quota and the deployment cap inside one write
    /// transaction whose required locks the caller already holds.
    async fn check_space_limits(
        &self,
        exec: &mut DbExec<'_>,
        owner: Id,
        quota: u32,
        deployment_max: Option<u32>,
    ) -> Result<(), HostError> {
        let mut owned_query = exec.sql();
        owned_query
            .push(
                "SELECT COUNT(*) FROM host_spaces \
                 WHERE owner_account_id = ",
            )
            .bind(owner)
            .push(" AND deleted_at IS NULL AND status IN ('active', 'creating', 'disabled')");
        let owned = exec.fetch_i64(owned_query).await?;
        if owned >= i64::from(quota) {
            return Err(HostError::Quota);
        }
        if let Some(max) = deployment_max {
            let mut total_query = exec.sql();
            total_query.push(
                "SELECT COUNT(*) FROM host_spaces WHERE deleted_at IS NULL \
                 AND status IN ('active', 'creating', 'disabled')",
            );
            let total = exec.fetch_i64(total_query).await?;
            if total >= i64::from(max) {
                return Err(HostError::Capacity);
            }
        }
        Ok(())
    }

    /// Evaluates whether the Cluster rolling-upgrade schema contract and live
    /// Pod build labels allow allocating new Spaces into non-default compute
    /// pools.
    ///
    /// Returns `None` when both schemas meet the fixed compute-pool baselines
    /// and every live Pod reports a parseable build label at or above the
    /// compute-pool Space schema baseline, or `Some(reason)` describing the
    /// blocking condition.
    #[must_use]
    pub fn evaluate_compute_pool_allocation_blocker(
        space_version: Option<i64>,
        space_min_reader: Option<i64>,
        host_version: Option<i64>,
        host_min_reader: Option<i64>,
        live_pod_labels: &[Option<String>],
    ) -> Option<String> {
        let space_schema = neha::schema::COMPUTE_POOLS_SPACE_SCHEMA_VERSION;
        let host_schema = crate::COMPUTE_POOLS_HOST_SCHEMA_VERSION;
        if !space_version.is_some_and(|version| version >= space_schema)
            || !space_min_reader.is_some_and(|version| version >= space_schema)
        {
            return Some(format!(
                "the Space schema contract is incomplete ({space_version:?}/{space_min_reader:?}, \
                 expected at least {space_schema}/{space_schema}); finish the rolling-upgrade contract \
                 before enabling non-default compute pools"
            ));
        }
        if !host_version.is_some_and(|version| version >= host_schema)
            || !host_min_reader.is_some_and(|version| version >= host_schema)
        {
            return Some(format!(
                "the Host schema contract is incomplete ({host_version:?}/{host_min_reader:?}, \
                 expected at least {host_schema}/{host_schema}); finish the rolling-upgrade contract \
                 before enabling non-default compute pools"
            ));
        }
        if live_pod_labels.iter().any(|label| {
            label
                .as_deref()
                .and_then(neha::schema::parse_schema_build_label)
                .is_none_or(|version| version < space_schema)
        }) {
            return Some(
                "live previous-build Cluster Pods remain; wait for all previous Space Pods to \
                 finish before enabling non-default compute pools"
                    .to_owned(),
            );
        }
        None
    }

    /// Returns why a non-default compute pool cannot take a new Space yet.
    ///
    /// `None` means the rollout is ready: every live Cluster Pod reports a
    /// parseable build label at or above the fixed compute-pool Space schema
    /// baseline, and both schemas are at least at the fixed compute-pool
    /// baselines (Space and Host versions and minimum readers). The gate
    /// compares against those baselines rather than the current release, so
    /// same-schema patch coexistence and later schema rollouts still allocate.
    /// `Some(reason)` is an operator diagnostic: a live Pod lacks compute-pool
    /// filters and ownership guards, its build label cannot prove its schema,
    /// or a schema has not finished the rolling-upgrade contract.
    /// SQLite/Local deployments have no Cluster contract.
    #[cfg(feature = "postgres")]
    pub async fn compute_pool_allocation_blocker(&self) -> Result<Option<String>, HostError> {
        let StorePool::Postgres { pool, .. } = &self.pool else {
            return Ok(None);
        };
        let sql = "SELECT \
               (SELECT version FROM neha_schema LIMIT 1) AS space_version, \
               (SELECT min_reader_version FROM neha_schema LIMIT 1) AS space_min_reader, \
               (SELECT version FROM host_schema LIMIT 1) AS host_version, \
               (SELECT min_reader_version FROM host_schema LIMIT 1) AS host_min_reader";
        let row = match sqlx::query(sqlx::AssertSqlSafe(sql))
            .fetch_optional(pool)
            .await
        {
            Ok(Some(row)) => row,
            Ok(None) => {
                return Ok(Some(
                    "the schema contract state is missing; finish the rolling-upgrade contract \
                     before enabling non-default compute pools"
                        .to_owned(),
                ));
            }
            Err(error) => {
                return Ok(Some(format!(
                    "the schema contract state could not be read: {error}"
                )));
            }
        };
        let space_version_row: Option<i64> = row.try_get("space_version").ok().flatten();
        let space_min_reader: Option<i64> = row.try_get("space_min_reader").ok().flatten();
        let host_version_row: Option<i64> = row.try_get("host_version").ok().flatten();
        let host_min_reader: Option<i64> = row.try_get("host_min_reader").ok().flatten();
        if let Some(reason) = Self::evaluate_compute_pool_allocation_blocker(
            space_version_row,
            space_min_reader,
            host_version_row,
            host_min_reader,
            &[],
        ) {
            return Ok(Some(reason));
        }
        let sql = format!(
            "SELECT DISTINCT app_version FROM cluster_nodes \
             WHERE last_heartbeat >= now() - interval '{} seconds'",
            neha::cluster::CLUSTER_LEASE_TTL_SECS,
        );
        let labels: Vec<Option<String>> =
            match sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .fetch_all(pool)
                .await
            {
                Ok(labels) => labels,
                Err(error) => {
                    return Ok(Some(format!(
                        "the live Cluster Pod state could not be read: {error}; the \
                         rolling-upgrade contract is not proven"
                    )));
                }
            };
        Ok(Self::evaluate_compute_pool_allocation_blocker(
            space_version_row,
            space_min_reader,
            host_version_row,
            host_min_reader,
            &labels,
        ))
    }

    /// A Local or Standalone backend has no Cluster contract to gate on.
    #[cfg(not(feature = "postgres"))]
    pub async fn compute_pool_allocation_blocker(&self) -> Result<Option<String>, HostError> {
        Ok(None)
    }

    /// Deletes Cluster membership rows whose heartbeat has been stale for an hour.
    #[cfg(feature = "postgres")]
    pub async fn prune_stale_cluster_nodes(&self) -> Result<u64, HostError> {
        let StorePool::Postgres { pool, .. } = &self.pool else {
            return Ok(0);
        };
        let deleted = sqlx::query(
            "DELETE FROM cluster_nodes WHERE last_heartbeat < now() - interval '1 hour'",
        )
        .execute(pool)
        .await?;
        Ok(deleted.rows_affected())
    }

    /// A SQLite/Local backend has no Cluster membership table.
    #[cfg(not(feature = "postgres"))]
    pub async fn prune_stale_cluster_nodes(&self) -> Result<u64, HostError> {
        Ok(0)
    }

    /// Marks a reserved Space active.
    pub async fn activate_space(&self, id: Id) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE host_spaces SET status = 'active' WHERE id = ")
                .bind(id)
                .push(" AND deleted_at IS NULL");
            exec.execute(q).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Sets one Space's status, returning whether the Space exists.
    pub async fn set_space_status(&self, id: Id, status: SpaceStatus) -> Result<bool, HostError> {
        if !status.is_administrable() {
            return Err(HostError::Invalid(
                "a Space status must be active or disabled".to_owned(),
            ));
        }
        let mut tx = self.begin_write().await?;
        let updated = {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE host_spaces SET status = ")
                .bind(status.as_str())
                .push(" WHERE id = ")
                .bind(id)
                .push(" AND deleted_at IS NULL");
            exec.execute(q).await?
        };
        tx.commit().await?;
        Ok(updated > 0)
    }

    /// Renames one Space.
    pub async fn rename_space(&self, id: Id, owner: Id, name: &str) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        let changed = {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE host_spaces SET name = ")
                .bind(name)
                .push(" WHERE id = ")
                .bind(id)
                .push(" AND owner_account_id = ")
                .bind(owner)
                .push(" AND deleted_at IS NULL AND status != 'deleted'");
            exec.execute(q).await?
        };
        if changed == 0 {
            let _ = tx.rollback().await;
            return Err(HostError::SpaceNotFound);
        }
        tx.commit().await?;
        Ok(())
    }

    /// Sets or clears one Space's custom domain.
    ///
    /// Clearing (`None`) works even on a soft-deleted Space so an Operator can
    /// immediately release its custom hostname before the 7-day purge window
    /// expires. Assigning a custom hostname requires a non-deleted Space.
    pub async fn set_space_custom_host(
        &self,
        id: Id,
        custom_host: Option<&str>,
    ) -> Result<HostSpace, HostError> {
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            if let Some(host) = custom_host {
                let mut check = exec.sql();
                check
                    .push("SELECT 1 FROM host_spaces WHERE custom_host = ")
                    .bind(host)
                    .push(" AND id != ")
                    .bind(id)
                    .push(" LIMIT 1");
                if exec.fetch_optional(check).await?.is_some() {
                    return Err(HostError::CustomHostTaken);
                }
            }
            let mut q = exec.sql();
            q.push("UPDATE host_spaces SET custom_host = ")
                .bind(custom_host)
                .push(" WHERE id = ")
                .bind(id);
            if custom_host.is_some() {
                q.push(" AND deleted_at IS NULL AND status != 'deleted'");
            }
            let changed = match exec.execute(q).await {
                Ok(changed) => changed,
                Err(error) if is_unique_violation(&error) => {
                    return Err(HostError::CustomHostTaken);
                }
                Err(error) => return Err(error.into()),
            };
            if changed == 0 {
                return Err(HostError::SpaceNotFound);
            }
            let mut select = exec.sql();
            push_select_spaces(&mut select);
            select.push(" WHERE id = ").bind(id);
            let row = exec
                .fetch_optional(select)
                .await?
                .ok_or(HostError::SpaceNotFound)?;
            Ok(space_from_row(&row)?)
        }
        .await;
        match result {
            Ok(space) => {
                tx.commit().await?;
                Ok(space)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Counts the available Spaces one account owns.
    pub async fn active_owned(&self, account: Id) -> Result<u32, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT COUNT(*) FROM host_spaces WHERE owner_account_id = ")
            .bind(account)
            .push(" AND deleted_at IS NULL AND status IN ('active', 'disabled')");
        let count = exec.fetch_i64(q).await?;
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }

    /// Returns whether a Space address is free.
    pub async fn address_free(&self, address: &str) -> Result<bool, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT 1 FROM host_spaces WHERE address = ")
            .bind(address)
            .push(" UNION ALL SELECT 1 FROM sealed_addresses WHERE address = ")
            .bind(address)
            .push(" LIMIT 1");
        Ok(exec.fetch_optional(q).await?.is_none())
    }

    /// Returns whether a deleted or purged Space reserved an address.
    pub async fn sealed_address(&self, address: &str) -> Result<bool, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        sealed_address_in(&mut exec, address).await
    }

    /// Returns the Spaces one account belongs to, newest first. The Owner
    /// remains a member of Spaces created before Memberships were stored
    /// explicitly.
    pub async fn spaces_for_account(&self, account: Id) -> Result<Vec<HostSpace>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT s.id, s.address, s.custom_host, s.name, s.owner_account_id, s.status, \
                    s.created_at, s.deleted_at, s.directory_synced_seq, s.compute_pool \
             FROM host_spaces s \
             WHERE s.deleted_at IS NULL AND s.status IN ('active', 'disabled') AND \
                   (s.owner_account_id = ",
        )
        .bind(account)
        .push(
            " OR EXISTS (SELECT 1 FROM space_members m \
                         WHERE m.space_id = s.id AND m.account_id = ",
        )
        .bind(account)
        .push(" AND m.left_at IS NULL)) ORDER BY s.created_at DESC, s.id DESC");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(space_from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Returns the Spaces one account owns, newest first.
    pub async fn spaces_for_owner(&self, account: Id) -> Result<Vec<HostSpace>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_spaces(&mut q);
        q.push(" WHERE owner_account_id = ").bind(account).push(
            " AND deleted_at IS NULL AND status IN ('active', 'disabled') ORDER BY created_at DESC",
        );
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(space_from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }
}

/// Reads the permanent address reservation inside the caller's transaction.
pub(crate) async fn sealed_address_in(
    exec: &mut DbExec<'_>,
    address: &str,
) -> Result<bool, HostError> {
    let mut q = exec.sql();
    q.push("SELECT 1 FROM sealed_addresses WHERE address = ")
        .bind(address);
    Ok(exec.fetch_optional(q).await?.is_some())
}

#[cfg(any(test, feature = "test-support"))]
impl HostStore {
    /// Backdates one Space row so a maintenance test can age a `creating` row.
    pub async fn set_space_created_at_for_test(
        &self,
        id: Id,
        created_at: i64,
    ) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.push("UPDATE host_spaces SET created_at = ")
            .bind(created_at)
            .push(" WHERE id = ")
            .bind(id);
        exec.execute(q).await?;
        tx.commit().await?;
        Ok(())
    }
}

#[cfg(test)]
mod touch_creating_tests {
    use neha::id::Id;
    use tempfile::tempdir;

    use crate::store::HostStore;

    #[tokio::test]
    async fn touch_creating_space_updates_creating_rows_only() {
        let dir = tempdir().unwrap();
        let store = HostStore::open(dir.path()).await.unwrap();
        let owner = store
            .create_account("owner@example.com", "Owner", "hash", true, 4)
            .await
            .unwrap();
        let space_id = Id::new();
        let reserved = store
            .reserve_space(space_id, "touch-test", "Touch Test", owner.id, 4, None)
            .await
            .unwrap();
        let refreshed_at = reserved.created_at + 60_000_000;
        store
            .touch_creating_space(space_id, refreshed_at)
            .await
            .unwrap();
        let after_touch = store.space(space_id).await.unwrap().unwrap();
        assert_eq!(after_touch.created_at, refreshed_at);

        store.activate_space(space_id).await.unwrap();
        store
            .touch_creating_space(space_id, refreshed_at + 60_000_000)
            .await
            .unwrap();
        let after_activate = store.space(space_id).await.unwrap().unwrap();
        assert_eq!(
            after_activate.created_at, refreshed_at,
            "touch_creating_space must not mutate an active Space's created_at"
        );
    }
}

#[cfg(test)]
mod cluster_node_prune_tests {
    use crate::store::HostStore;

    #[tokio::test]
    async fn prune_stale_cluster_nodes_is_a_noop_on_sqlite() {
        let directory = tempfile::tempdir().unwrap();
        let store = HostStore::open(directory.path()).await.unwrap();
        assert_eq!(store.prune_stale_cluster_nodes().await.unwrap(), 0);
    }

    #[cfg(all(feature = "postgres", feature = "test-support"))]
    #[tokio::test]
    async fn prune_stale_cluster_nodes_removes_only_rows_older_than_an_hour() {
        use sqlx::Connection as _;

        let Some(url) = neha_sql::postgres::test_database_url() else {
            return;
        };
        let (pool, schema) = neha_sql::postgres::test_pool_with(&url, &[], &[], |connection| {
            Box::pin(async move {
                sqlx::raw_sql(sqlx::AssertSqlSafe(
                    crate::store::schema::postgres::FRESH_HOST_BASELINE_SQL.as_str(),
                ))
                .execute(&mut *connection)
                .await?;
                sqlx::raw_sql(
                    "CREATE TABLE cluster_nodes (\
                         pod_id UUID PRIMARY KEY, \
                         pod_addr TEXT NOT NULL DEFAULT '', \
                         last_heartbeat TIMESTAMPTZ NOT NULL, \
                         draining BOOLEAN NOT NULL DEFAULT false, \
                         app_version TEXT, \
                         compute_pool TEXT NOT NULL DEFAULT 'default')",
                )
                .execute(&mut *connection)
                .await?;
                Ok::<(), neha_sql::postgres::PgError>(())
            })
        })
        .await
        .unwrap();
        let control = neha_sql::postgres::control_pool_from(&pool).await.unwrap();
        let store = HostStore::open_postgres_with_control((*pool).clone(), control.clone())
            .await
            .unwrap();
        let fresh: String = sqlx::query_scalar(
            "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining) \
             VALUES (gen_random_uuid(), '127.0.0.1:7337', now(), false) \
             RETURNING pod_id::text",
        )
        .fetch_one(&*pool)
        .await
        .unwrap();
        let recent: String = sqlx::query_scalar(
            "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining) \
             VALUES (gen_random_uuid(), '127.0.0.1:7340', now() - interval '59 minutes', false) \
             RETURNING pod_id::text",
        )
        .fetch_one(&*pool)
        .await
        .unwrap();
        for (addr, draining) in [("127.0.0.1:7338", false), ("127.0.0.1:7339", true)] {
            sqlx::query(
                "INSERT INTO cluster_nodes (pod_id, pod_addr, last_heartbeat, draining) \
                 VALUES (gen_random_uuid(), $1, now() - interval '2 hours', $2)",
            )
            .bind(addr)
            .bind(draining)
            .execute(&*pool)
            .await
            .unwrap();
        }

        assert_eq!(store.prune_stale_cluster_nodes().await.unwrap(), 2);
        let mut remaining: Vec<String> =
            sqlx::query_scalar("SELECT pod_id::text FROM cluster_nodes")
                .fetch_all(&*pool)
                .await
                .unwrap();
        remaining.sort();
        let mut expected = vec![fresh, recent];
        expected.sort();
        assert_eq!(remaining, expected);

        store.close().await;
        control.close().await;
        pool.close().await;
        let options = url
            .parse::<sqlx::postgres::PgConnectOptions>()
            .unwrap()
            .statement_cache_capacity(0);
        let mut admin = sqlx::postgres::PgConnection::connect_with(&options)
            .await
            .unwrap();
        sqlx::query(sqlx::AssertSqlSafe(format!(
            "DROP SCHEMA IF EXISTS {schema} CASCADE"
        )))
        .execute(&mut admin)
        .await
        .unwrap();
        admin.close().await.unwrap();
    }
}
