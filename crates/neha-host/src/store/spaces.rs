//! Unified Space directory, Membership, Space invitation, and cross-Host lock
//! persistence on [`HostStore`].
//!
//! Every query runs through [`neha_sql::db::Sql`] and
//! [`neha_sql::db::DbExec`] against the shared `host_*` and `space_*` tables
//! so SQLite and PostgreSQL execute the same contracts.

use std::collections::HashMap;
use std::time::Duration;

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
#[cfg(feature = "postgres")]
use neha_sql::db::DbTx;
use neha_sql::db::{DbExec, LockKey, Sql, batch_chunks, is_unique_violation};
#[cfg(feature = "postgres")]
use sqlx::Row as _;

use super::rows::{
    ReceivedSpaceInvitationRow, received_space_invitation_from_row, space_from_row,
    space_invitation_from_row, space_member_from_row,
};
use super::{
    DEFAULT_COMPUTE_POOL, DELETED_SPACE_RETENTION, DepartLockedOutcome, HostAccount, HostError,
    HostMaintenanceLock, HostSession, HostSpace, HostSpaceDirectoryLock, HostSpaceInvitation,
    HostSpaceInvitationSummary, HostSpaceMember, HostSpaceTransferLock, HostStore,
    MAX_PENDING_DIRECT_INVITATIONS, SpaceInvitationKind, SpaceInvitationLookup, SpaceLeave,
    StorePool, hash_token, normalize_email, normalize_invitation_label, normalize_username,
    space_invitation_code_purpose, space_invitation_token, valid_compute_pool,
    validate_space_invitation_max_uses,
};

/// The columns every `HostSpace` read expects.
const SPACE_COLUMNS: &str = "id, address, name, owner_account_id, status, created_at, \
     deleted_at, directory_synced_seq, compute_pool";

/// The columns every `HostSpaceInvitation` read expects.
const SPACE_INVITATION_COLUMNS: &str = "id, space_id, created_by, created_at, expires_at, \
     used_at, used_by, revoked_at, label, max_uses, use_count, token_hash, \
     recipient_identifier, declined_at, landing_kind, landing_id";

fn push_select_spaces(q: &mut Sql<'_>) {
    q.push("SELECT ")
        .push(SPACE_COLUMNS)
        .push(" FROM host_spaces");
}

fn push_select_space_invitations(q: &mut Sql<'_>) {
    q.push("SELECT ")
        .push(SPACE_INVITATION_COLUMNS)
        .push(" FROM space_invitations");
}

/// How one transactional acceptance names its invitation: by the digest of its
/// bearer token (never the token), or by its identifier.
enum SpaceInvitationRef {
    /// The SHA-256 digest of the invitation's bearer token.
    TokenHash([u8; 32]),
    /// The invitation's identifier.
    Id(Id),
}

/// The result of accepting one Space invitation in a single transaction.
#[derive(Clone, Debug)]
pub(crate) struct AcceptedSpaceInvitation {
    /// The invitation after this acceptance consumed it, when it did.
    pub(crate) invitation: HostSpaceInvitation,
    /// Whether this acceptance inserted a new Membership.
    pub(crate) inserted: bool,
    /// Whether the caller must apply the invitation's landing target now.
    ///
    /// True when the invitation names a landing target and this acceptance
    /// admits a new Member, lets an existing Member redeem a live use, or
    /// lets the Account that already consumed an exhausted link retry it. A
    /// plain Space invitation accepted by an existing Member applies no
    /// landing.
    pub(crate) apply_landing: bool,
}

/// Appends `WHERE` and the predicate that names one invitation in `q`.
fn push_space_invitation_where<'a>(q: &mut Sql<'a>, invitation: &'a SpaceInvitationRef) {
    q.push(" WHERE ");
    match invitation {
        SpaceInvitationRef::TokenHash(token_hash) => {
            q.push("token_hash = ").bind(token_hash);
        }
        SpaceInvitationRef::Id(invitation_id) => {
            q.push("id = ").bind(*invitation_id);
        }
    }
}

/// Consumes one live invitation use inside the caller's transaction.
///
/// Both a joining Member and an existing Member redeeming a landing
/// invitation take the same conditional increment, so a finite invitation
/// records `used_at` and `used_by` exactly once and concurrent accepts cannot
/// overrun `max_uses`.
async fn consume_space_invitation_in(
    exec: &mut DbExec<'_>,
    key: &SpaceInvitationRef,
    account_id: Id,
    now: i64,
    invitation: &mut HostSpaceInvitation,
) -> Result<(), HostError> {
    let mut consume = exec.sql();
    consume
        .push(
            "UPDATE space_invitations \
             SET use_count = use_count + 1, \
                 used_at = CASE WHEN max_uses > 0 AND use_count + 1 >= max_uses THEN ",
        )
        .bind(now)
        .push(
            " ELSE used_at END, \
                 used_by = CASE WHEN max_uses > 0 AND use_count + 1 >= max_uses THEN ",
        )
        .bind(account_id)
        .push(" ELSE used_by END");
    push_space_invitation_where(&mut consume, key);
    consume
        .push(
            " AND used_at IS NULL AND revoked_at IS NULL \
              AND (max_uses = 0 OR use_count < max_uses) AND expires_at > ",
        )
        .bind(now);
    if exec.execute(consume).await? == 0 {
        return Err(HostError::Invitation(
            "the invitation is not valid or has expired",
        ));
    }
    invitation.use_count = invitation.use_count.saturating_add(1);
    if invitation.max_uses > 0 && invitation.use_count >= invitation.max_uses {
        invitation.used_at = Some(now);
        invitation.used_by = Some(account_id);
    }
    Ok(())
}

/// Appends the predicates every received-inbox read shares: the invitation is
/// a live direct invitation for `recipient`'s current Membership state.
///
/// A recipient who is already an active Member of the Space, or whose prior
/// Membership ended at or after the invitation was made, cannot act on it.
fn push_received_invitation_where(q: &mut Sql<'_>, now: i64) {
    q.push(
        " AND i.token_hash IS NULL \
           AND i.declined_at IS NULL AND i.revoked_at IS NULL AND i.used_at IS NULL \
           AND i.expires_at > ",
    )
    .bind(now)
    .push(
        " AND (i.max_uses = 0 OR i.use_count < i.max_uses) \
           AND NOT EXISTS ( \
             SELECT 1 FROM host_accounts r \
             WHERE (r.email = i.recipient_identifier OR r.username = i.recipient_identifier) \
               AND ( \
                 r.id = s.owner_account_id \
                 OR EXISTS (SELECT 1 FROM space_members m WHERE m.space_id = i.space_id \
                            AND m.account_id = r.id AND m.left_at IS NULL) \
                 OR EXISTS (SELECT 1 FROM space_members m WHERE m.space_id = i.space_id \
                            AND m.account_id = r.id AND m.left_at IS NOT NULL \
                            AND m.left_at >= i.created_at) \
               ) \
           )",
    );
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
    pub async fn spaces_by_status(&self, status: &str) -> Result<Vec<HostSpace>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_spaces(&mut q);
        q.push(" WHERE status = ")
            .bind(status)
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
            if space.deleted_at.is_some() || !matches!(space.status.as_str(), "active" | "disabled")
            {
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
            space.status = "deleted".to_owned();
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

            space.status = "active".to_owned();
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
        let mut insert_space = exec.sql();
        insert_space
            .insert_unscoped("host_spaces")
            .col("id", id)
            .col("address", address)
            .col("name", name)
            .col("owner_account_id", owner)
            .col("status", "creating")
            .col("created_at", created_at)
            .col("compute_pool", compute_pool)
            .finish();
        if let Err(error) = exec.execute(insert_space).await {
            if is_unique_violation(&error) {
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
            name: name.to_owned(),
            owner_account_id: owner,
            status: "creating".to_owned(),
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
            self.insert_space_row(&mut exec, id, address, name, owner, created_at, &selected)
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
        let space_schema = neha::schema::COMPUTE_POOLS_SPACE_SCHEMA_VERSION;
        let host_schema = crate::COMPUTE_POOLS_HOST_SCHEMA_VERSION;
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
        if !space_version_row.is_some_and(|version| version >= space_schema)
            || !space_min_reader.is_some_and(|version| version >= space_schema)
        {
            return Ok(Some(format!(
                "the Space schema contract is incomplete ({space_version_row:?}/{space_min_reader:?}, \
                 expected at least {space_schema}/{space_schema}); finish the rolling-upgrade contract \
                 before enabling non-default compute pools"
            )));
        }
        if !host_version_row.is_some_and(|version| version >= host_schema)
            || !host_min_reader.is_some_and(|version| version >= host_schema)
        {
            return Ok(Some(format!(
                "the Host schema contract is incomplete ({host_version_row:?}/{host_min_reader:?}, \
                 expected at least {host_schema}/{host_schema}); finish the rolling-upgrade contract \
                 before enabling non-default compute pools"
            )));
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
        if labels.iter().any(|label| {
            label
                .as_deref()
                .and_then(neha::schema::parse_schema_build_label)
                .is_none_or(|version| version < space_schema)
        }) {
            return Ok(Some(
                "live previous-build Cluster Pods remain; wait for all previous Space Pods to \
                 finish before enabling non-default compute pools"
                    .to_owned(),
            ));
        }
        Ok(None)
    }

    /// A Local or Standalone backend has no Cluster contract to gate on.
    #[cfg(not(feature = "postgres"))]
    pub async fn compute_pool_allocation_blocker(&self) -> Result<Option<String>, HostError> {
        Ok(None)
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
    pub async fn set_space_status(&self, id: Id, status: &str) -> Result<bool, HostError> {
        if !matches!(status, "active" | "disabled") {
            return Err(HostError::Invalid(
                "a Space status must be active or disabled".to_owned(),
            ));
        }
        let mut tx = self.begin_write().await?;
        let updated = {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE host_spaces SET status = ")
                .bind(status)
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
            "SELECT s.id, s.address, s.name, s.owner_account_id, s.status, s.created_at, \
                    s.deleted_at, s.directory_synced_seq, s.compute_pool FROM host_spaces s \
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

    // -------------------------------------------------------------------------
    // Space Members & Directory sync
    // -------------------------------------------------------------------------

    /// Returns whether one Account still has a current Membership row,
    /// including a frozen Account whose Membership is otherwise inactive.
    pub async fn space_member_present(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<bool, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT 1 FROM space_members WHERE space_id = ")
            .bind(space_id)
            .push(" AND account_id = ")
            .bind(account_id)
            .push(" AND left_at IS NULL");
        Ok(exec.fetch_optional(q).await?.is_some())
    }

    /// Returns whether one Account still belongs to one active Space.
    pub async fn space_member_active(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<bool, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT 1 FROM host_spaces sp JOIN space_members m ON m.space_id = sp.id \
             JOIN host_accounts a ON a.id = m.account_id AND a.status = 'active' \
             WHERE sp.id = ",
        )
        .bind(space_id)
        .push(" AND m.account_id = ")
        .bind(account_id)
        .push(" AND m.left_at IS NULL AND sp.status = 'active' AND sp.deleted_at IS NULL");
        Ok(exec.fetch_optional(q).await?.is_some())
    }

    /// Indexed O(1) active-Member check by `(space_id, subject)`.
    pub async fn member_active_by_subject(
        &self,
        space_id: Id,
        subject: &str,
    ) -> Result<Option<bool>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT (m.left_at IS NULL AND a.status = 'active' \
                     AND sp.status = 'active' AND sp.deleted_at IS NULL) \
             FROM space_members m \
             JOIN host_spaces sp ON sp.id = m.space_id \
             JOIN host_accounts a ON a.id = m.account_id \
             WHERE m.space_id = ",
        )
        .bind(space_id)
        .push(" AND m.subject = ")
        .bind(subject)
        .push(" LIMIT 1");
        let row = exec.fetch_optional(q).await?;
        row.map(|row| row.col_bool(0))
            .transpose()
            .map_err(Into::into)
    }

    /// Indexed O(1) active-Member Account lookup by `(space_id, subject)`.
    pub async fn account_by_space_subject(
        &self,
        space_id: Id,
        subject: &str,
    ) -> Result<Option<Id>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT account_id FROM space_members WHERE space_id = ")
            .bind(space_id)
            .push(" AND subject = ")
            .bind(subject)
            .push(" AND left_at IS NULL LIMIT 1");
        let row = exec.fetch_opt_str(q).await?;
        row.map(|id| {
            id.parse()
                .map_err(|_| HostError::Invalid("bad account id".to_owned()))
        })
        .transpose()
    }

    /// Indexed batch lookup of `(subject -> account_id)` for one Space,
    /// including departed Members for directory reconciliation.
    pub async fn accounts_by_space_subjects(
        &self,
        space_id: Id,
        subjects: &[&str],
    ) -> Result<HashMap<String, Id>, HostError> {
        if subjects.is_empty() {
            return Ok(HashMap::new());
        }
        let mut unique: Vec<&str> = subjects.to_vec();
        unique.sort_unstable();
        unique.dedup();
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let dialect = exec.dialect();
        let mut found = HashMap::with_capacity(unique.len());
        for chunk in batch_chunks(dialect, &unique) {
            let mut q = exec.sql();
            q.push("SELECT subject, account_id FROM space_members WHERE space_id = ")
                .bind(space_id)
                .push(" AND subject ")
                .in_strings(chunk);
            for row in exec.fetch_all(q).await? {
                let subject = row.get_str("subject")?;
                let account_id: Id = row
                    .get_str("account_id")?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))?;
                found.insert(subject, account_id);
            }
        }
        Ok(found)
    }

    /// Indexed O(1) lookup of active `(space_id, account_id)` rows matching `subject`.
    pub async fn spaces_by_subject(&self, subject: &str) -> Result<Vec<(Id, Id)>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT m.space_id, m.account_id \
             FROM space_members m \
             JOIN host_spaces s ON s.id = m.space_id \
             WHERE m.subject = ",
        )
        .bind(subject)
        .push(" AND m.left_at IS NULL AND s.status = 'active' AND s.deleted_at IS NULL");
        let rows = exec.fetch_all(q).await?;
        rows.into_iter()
            .map(|row| {
                let space = row
                    .get_str("space_id")?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad Space id".to_owned()))?;
                let account = row
                    .get_str("account_id")?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))?;
                Ok((space, account))
            })
            .collect()
    }

    /// Returns `space_members.account_id` rows for one Space whose `subject` is `NULL`.
    pub async fn unbackfilled_space_member_accounts(
        &self,
        space_id: Id,
    ) -> Result<Vec<Id>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT account_id FROM space_members WHERE space_id = ")
            .bind(space_id)
            .push(" AND subject IS NULL ORDER BY account_id");
        let rows = exec.fetch_all(q).await?;
        rows.into_iter()
            .map(|row| {
                row.col_str(0)?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))
            })
            .collect()
    }

    /// Returns active Space ids that still have at least one `space_members` row with `subject IS NULL`.
    pub async fn spaces_with_unbackfilled_subjects(&self) -> Result<Vec<Id>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT DISTINCT m.space_id \
             FROM space_members m \
             JOIN host_spaces s ON s.id = m.space_id \
             WHERE m.subject IS NULL AND s.status = 'active' AND s.deleted_at IS NULL",
        );
        let rows = exec.fetch_all(q).await?;
        rows.into_iter()
            .map(|row| {
                row.col_str(0)?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad Space id".to_owned()))
            })
            .collect()
    }

    /// Lazily sets `space_members.subject` for rows in `space_id` where `subject IS NULL`.
    pub async fn set_space_member_subjects(
        &self,
        space_id: Id,
        subjects: &[(Id, String)],
    ) -> Result<usize, HostError> {
        if subjects.is_empty() {
            return Ok(0);
        }
        let mut tx = self.begin_write().await?;
        let result = {
            let mut exec = tx.exec();
            set_space_member_subjects_in(&mut exec, space_id, subjects).await
        };
        match result {
            Ok(updated) => {
                tx.commit().await?;
                Ok(updated)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Returns the generation of a leave whose cleanup is still pending.
    pub async fn pending_member_cleanup_generation(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<Option<i64>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT left_at FROM space_members WHERE space_id = ")
            .bind(space_id)
            .push(" AND account_id = ")
            .bind(account_id)
            .push(" AND left_at IS NOT NULL AND cleanup_completed_at IS NULL");
        exec.fetch_opt_i64(q).await.map_err(Into::into)
    }

    /// Returns whether a Membership row exists, including one already left.
    pub async fn space_membership_exists(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<bool, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT 1 FROM space_members WHERE space_id = ")
            .bind(space_id)
            .push(" AND account_id = ")
            .bind(account_id);
        Ok(exec.fetch_optional(q).await?.is_some())
    }

    /// Marks a non-Owner Membership left and revokes only this Space's
    /// credentials. The root Sessions stay live for every other Space.
    ///
    /// A single write transaction makes the Owner check, the left marker, and
    /// the credential deletion one decision. A concurrent second leave sees the
    /// retained Membership and can finish the same idempotent cleanup.
    pub async fn leave_space(&self, space_id: Id, account_id: Id) -> Result<SpaceLeave, HostError> {
        self.depart_space_member(space_id, account_id, true).await
    }

    /// Marks one active non-Owner Membership removed and revokes only this
    /// Space's credentials. Unlike self-leave, a repeated removal is a miss:
    /// the retained Membership proves the target already left.
    pub async fn remove_space_member(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<SpaceLeave, HostError> {
        self.depart_space_member(space_id, account_id, false).await
    }

    async fn depart_space_member(
        &self,
        space_id: Id,
        account_id: Id,
        self_leave: bool,
    ) -> Result<SpaceLeave, HostError> {
        let mut tx = self.begin_write().await?;
        let result = {
            let mut exec = tx.exec();
            Self::depart_space_member_in(&mut exec, space_id, account_id, self_leave).await
        };
        match result {
            Ok(leave) => {
                tx.commit().await?;
                Ok(leave)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    async fn depart_space_member_in(
        exec: &mut DbExec<'_>,
        space_id: Id,
        account_id: Id,
        self_leave: bool,
    ) -> Result<SpaceLeave, HostError> {
        let mut select_space = exec.sql();
        push_select_spaces(&mut select_space);
        select_space.push(" WHERE id = ").bind(space_id);
        let row = exec
            .fetch_optional(select_space)
            .await?
            .ok_or(HostError::SpaceNotFound)?;
        let space = space_from_row(&row)?;
        if space.deleted_at.is_some() || !matches!(space.status.as_str(), "active" | "disabled") {
            return Err(HostError::SpaceNotFound);
        }
        if space.owner_account_id == account_id {
            return Err(HostError::SpaceOwnerCannotLeave);
        }
        let mut select_member = exec.sql();
        select_member
            .push(
                "SELECT left_at, cleanup_completed_at FROM space_members \
                 WHERE space_id = ",
            )
            .bind(space_id)
            .push(" AND account_id = ")
            .bind(account_id);
        let Some(member_row) = exec.fetch_optional(select_member).await? else {
            return Err(HostError::SpaceNotFound);
        };
        let left_at = member_row.get_opt_i64("left_at")?;
        let cleanup_completed_at = member_row.get_opt_i64("cleanup_completed_at")?;
        if let Some(generation) = left_at {
            if !self_leave {
                return Err(HostError::SpaceNotFound);
            }
            return Ok(SpaceLeave {
                space,
                host_sessions: Vec::new(),
                generation,
                cleaned: cleanup_completed_at.is_some(),
            });
        }

        let now = Timestamp::now().as_microseconds();
        let mut select_sessions = exec.sql();
        select_sessions
            .push("SELECT host_session_id FROM space_sessions WHERE space_id = ")
            .bind(space_id)
            .push(" AND account_id = ")
            .bind(account_id);
        let rows = exec.fetch_all(select_sessions).await?;
        let mut host_sessions = Vec::with_capacity(rows.len());
        for row in rows {
            host_sessions.push(
                row.col_str(0)?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad session id".to_owned()))?,
            );
        }
        let mut mark_left = exec.sql();
        mark_left
            .push("UPDATE space_members SET left_at = ")
            .bind(now)
            .push(" WHERE space_id = ")
            .bind(space_id)
            .push(" AND account_id = ")
            .bind(account_id)
            .push(" AND left_at IS NULL");
        exec.execute(mark_left).await?;

        let mut del_sessions = exec.sql();
        del_sessions
            .push("DELETE FROM space_sessions WHERE space_id = ")
            .bind(space_id)
            .push(" AND account_id = ")
            .bind(account_id);
        exec.execute(del_sessions).await?;

        // A handoff made before the leave must not become usable again if
        // the Account is invited back later.
        let mut del_handoffs = exec.sql();
        del_handoffs
            .push("DELETE FROM handoffs WHERE space_id = ")
            .bind(space_id)
            .push(" AND account_id = ")
            .bind(account_id);
        exec.execute(del_handoffs).await?;

        Ok(SpaceLeave {
            space,
            host_sessions,
            generation: now,
            cleaned: false,
        })
    }

    /// Marks the Space-side disposal for one left Membership complete.
    pub async fn complete_space_member_cleanup(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE space_members SET cleanup_completed_at = ")
                .bind(Timestamp::now().as_microseconds())
                .push(" WHERE space_id = ")
                .bind(space_id)
                .push(" AND account_id = ")
                .bind(account_id)
                .push(" AND left_at IS NOT NULL");
            exec.execute(q).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Returns the Members whose Space-side cleanup is still pending, with the
    /// Membership generation each leave closed.
    pub async fn pending_space_member_cleanups(
        &self,
        space_id: Id,
    ) -> Result<Vec<(Id, i64)>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT account_id, left_at FROM space_members \
             WHERE space_id = ",
        )
        .bind(space_id)
        .push(
            " AND left_at IS NOT NULL AND cleanup_completed_at IS NULL \
              ORDER BY left_at, account_id",
        );
        let rows = exec.fetch_all(q).await?;
        rows.into_iter()
            .map(|row| {
                let account = row
                    .get_str("account_id")?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))?;
                let generation = row.get_i64("left_at")?;
                Ok((account, generation))
            })
            .collect()
    }

    /// Returns the active Spaces that still owe a Member cleanup.
    pub async fn spaces_with_pending_member_cleanups(&self) -> Result<Vec<Id>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT DISTINCT m.space_id FROM space_members m \
             JOIN host_spaces sp ON sp.id = m.space_id \
             WHERE m.left_at IS NOT NULL AND m.cleanup_completed_at IS NULL \
               AND sp.status = 'active' AND sp.deleted_at IS NULL",
        );
        let rows = exec.fetch_all(q).await?;
        rows.into_iter()
            .map(|row| {
                row.col_str(0)?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad Space id".to_owned()))
            })
            .collect()
    }

    /// Returns the role one Account holds in one Space, if any.
    pub async fn space_membership(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<Option<String>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        space_membership_in(&mut exec, space_id, account_id).await
    }

    /// Replaces the host's cached role rows and Owner for one Space from the
    /// Space Record. An existing Membership keeps its joined time and left
    /// state. A single-Space Owner becomes the only Operator atomically.
    pub async fn apply_space_directory(
        &self,
        space_id: Id,
        owner: Id,
        roles: &[(Id, &str)],
        operator_owner: Option<Id>,
        synced_seq: Option<Seq>,
    ) -> Result<(), HostError> {
        for (_, role) in roles {
            if !matches!(*role, "owner" | "admin" | "member") {
                return Err(HostError::Invalid("unknown Space role".to_owned()));
            }
        }
        let is_sqlite = match &self.pool {
            StorePool::Sqlite(_) => true,
            #[cfg(feature = "postgres")]
            StorePool::Postgres { .. } => false,
        };
        if is_sqlite {
            // Fast read-only diff check so steady-state syncs perform zero writes
            // and avoid acquiring a SQLite write lock.
            let mut read = self.begin_read().await?;
            let mut exec = read.exec();
            if !self
                .space_directory_needs_write(
                    &mut exec,
                    space_id,
                    owner,
                    roles,
                    operator_owner,
                    synced_seq,
                )
                .await?
            {
                return Ok(());
            }
        }
        let space_str = space_id.to_string();
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            exec.lock(LockKey::HostSpaceDirectory(&space_str)).await?;
            self.apply_space_directory_in(
                &mut exec,
                space_id,
                owner,
                roles,
                operator_owner,
                synced_seq,
            )
            .await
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
        match (&self.pool, lock) {
            (StorePool::Sqlite(_), HostSpaceDirectoryLock::Local) => {
                self.apply_space_directory(space_id, owner, roles, operator_owner, synced_seq)
                    .await
            }
            #[cfg(feature = "postgres")]
            (StorePool::Postgres { .. }, HostSpaceDirectoryLock::Postgres { transaction }) => {
                let mut tx = DbTx::Postgres(transaction);
                let result = {
                    let mut exec = tx.exec();
                    self.apply_space_directory_in(
                        &mut exec,
                        space_id,
                        owner,
                        roles,
                        operator_owner,
                        synced_seq,
                    )
                    .await
                };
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
            #[cfg(feature = "postgres")]
            _ => Err(HostError::Invalid(
                "the PostgreSQL directory lock is unavailable".to_owned(),
            )),
        }
    }

    /// Reconciles one Space's directory, re-checks departure authorization
    /// against the freshly synced rows, and commits the departure atomically
    /// under the caller's held directory lock.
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
    ) -> Result<DepartLockedOutcome, HostError> {
        let mut tx = match (&self.pool, lock) {
            (StorePool::Sqlite(_), HostSpaceDirectoryLock::Local) => self.begin_write().await?,
            #[cfg(feature = "postgres")]
            (StorePool::Postgres { .. }, HostSpaceDirectoryLock::Postgres { transaction }) => {
                DbTx::Postgres(transaction)
            }
            #[cfg(feature = "postgres")]
            _ => {
                return Err(HostError::Invalid(
                    "the PostgreSQL directory lock is unavailable".to_owned(),
                ));
            }
        };
        let result = async {
            let mut exec = tx.exec();
            self.apply_space_directory_in(
                &mut exec,
                space_id,
                owner,
                roles,
                operator_owner,
                synced_seq,
            )
            .await?;
            let mut select_space = exec.sql();
            push_select_spaces(&mut select_space);
            select_space.push(" WHERE id = ").bind(space_id);
            let row = exec
                .fetch_optional(select_space)
                .await?
                .ok_or(HostError::SpaceNotFound)?;
            let space = space_from_row(&row)?;
            if space.deleted_at.is_some() || !matches!(space.status.as_str(), "active" | "disabled")
            {
                return Err(HostError::SpaceNotFound);
            }
            if space.owner_account_id == target_id {
                return Ok(DepartLockedOutcome::TargetIsOwner);
            }
            if !self_leave {
                let caller_role = match caller_id {
                    Some(caller) => Self::space_role_in(&mut exec, space_id, caller).await?,
                    None => None,
                };
                match caller_role.as_deref() {
                    Some("owner") => {}
                    Some("admin") => {
                        let target_role =
                            Self::space_role_in(&mut exec, space_id, target_id).await?;
                        if target_role.as_deref().is_some_and(|role| role != "member") {
                            return Ok(DepartLockedOutcome::AdminCannotRemoveRole);
                        }
                    }
                    _ => return Ok(DepartLockedOutcome::CallerNotAuthorized),
                }
            }
            let leave =
                Self::depart_space_member_in(&mut exec, space_id, target_id, self_leave).await?;
            Ok(DepartLockedOutcome::Departed(leave))
        }
        .await;
        match result {
            Ok(outcome) => {
                tx.commit().await?;
                Ok(outcome)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    async fn space_directory_needs_write(
        &self,
        exec: &mut DbExec<'_>,
        space_id: Id,
        owner: Id,
        roles: &[(Id, &str)],
        operator_owner: Option<Id>,
        synced_seq: Option<Seq>,
    ) -> Result<bool, HostError> {
        if let Some(operator_owner) = operator_owner {
            let operator_str = operator_owner.to_string();
            let mut q = exec.sql();
            q.push("SELECT id FROM host_accounts WHERE is_operator = 1");
            let current_operators: Vec<String> = exec
                .fetch_all(q)
                .await?
                .into_iter()
                .map(|row| row.col_str(0))
                .collect::<Result<_, _>>()?;
            if current_operators.len() != 1 || current_operators[0] != operator_str {
                return Ok(true);
            }
        }
        let owner_str = owner.to_string();
        let mut space_q = exec.sql();
        space_q
            .push("SELECT owner_account_id, directory_synced_seq FROM host_spaces WHERE id = ")
            .bind(space_id);
        let current_space = exec.fetch_optional(space_q).await?;
        let target_seq = synced_seq.filter(|seq| *seq > Seq::ZERO).map(Seq::as_i64);
        if let Some(row) = current_space {
            let existing_owner = row.get_str("owner_account_id")?;
            let existing_seq = row.get_opt_i64("directory_synced_seq")?;
            if existing_owner != owner_str {
                return Ok(true);
            }
            if target_seq.is_some_and(|seq| existing_seq.is_none_or(|cur| seq > cur)) {
                return Ok(true);
            }
        }
        let mut members_q = exec.sql();
        members_q
            .push("SELECT account_id, role, subject FROM space_members WHERE space_id = ")
            .bind(space_id);
        let rows = exec.fetch_all(members_q).await?;
        let mut current_members: HashMap<String, (String, Option<String>)> =
            HashMap::with_capacity(rows.len());
        for row in rows {
            current_members.insert(
                row.get_str("account_id")?,
                (row.get_str("role")?, row.get_opt_str("subject")?),
            );
        }
        for (account, role) in roles {
            let expected_subject = self.subject_for(space_id, *account);
            match current_members.get(&account.to_string()) {
                Some((existing_role, existing_subject))
                    if existing_role == role
                        && (expected_subject.is_none()
                            || existing_subject.as_deref() == expected_subject.as_deref()) => {}
                _ => return Ok(true),
            }
        }
        Ok(false)
    }

    async fn apply_space_directory_in(
        &self,
        exec: &mut DbExec<'_>,
        space_id: Id,
        owner: Id,
        roles: &[(Id, &str)],
        operator_owner: Option<Id>,
        synced_seq: Option<Seq>,
    ) -> Result<(), HostError> {
        for (_, role) in roles {
            if !matches!(*role, "owner" | "admin" | "member") {
                return Err(HostError::Invalid("unknown Space role".to_owned()));
            }
        }
        if let Some(operator_owner) = operator_owner {
            let operator_str = operator_owner.to_string();
            let mut op_q = exec.sql();
            op_q.push("SELECT id FROM host_accounts WHERE is_operator = 1");
            let current_operators: Vec<String> = exec
                .fetch_all(op_q)
                .await?
                .into_iter()
                .map(|row| row.col_str(0))
                .collect::<Result<_, _>>()?;
            let already_exact =
                current_operators.len() == 1 && current_operators[0] == operator_str;
            if !already_exact {
                if current_operators.iter().any(|id| id != &operator_str) {
                    let mut demote = exec.sql();
                    demote
                        .push("UPDATE host_accounts SET is_operator = 0 WHERE is_operator = 1 AND id <> ")
                        .bind(operator_str.as_str());
                    exec.execute(demote).await?;
                }
                if !current_operators.iter().any(|id| id == &operator_str) {
                    let mut promote = exec.sql();
                    promote
                        .push("UPDATE host_accounts SET is_operator = 1 WHERE id = ")
                        .bind(operator_str.as_str());
                    exec.execute(promote).await?;
                }
            }
        }
        let owner_str = owner.to_string();
        let mut space_q = exec.sql();
        space_q
            .push("SELECT owner_account_id, directory_synced_seq FROM host_spaces WHERE id = ")
            .bind(space_id);
        let current_space = exec.fetch_optional(space_q).await?;
        let target_seq = synced_seq.filter(|seq| *seq > Seq::ZERO).map(Seq::as_i64);
        if let Some(row) = current_space {
            let existing_owner = row.get_str("owner_account_id")?;
            let existing_seq = row.get_opt_i64("directory_synced_seq")?;
            let owner_changed = existing_owner != owner_str;
            let advance_seq = target_seq.filter(|seq| existing_seq.is_none_or(|cur| *seq > cur));
            match (owner_changed, advance_seq) {
                (true, Some(seq)) => {
                    let mut update = exec.sql();
                    update
                        .push("UPDATE host_spaces SET owner_account_id = ")
                        .bind(owner_str.as_str())
                        .push(", directory_synced_seq = ")
                        .bind(seq)
                        .push(" WHERE id = ")
                        .bind(space_id);
                    exec.execute(update).await?;
                }
                (true, None) => {
                    let mut update = exec.sql();
                    update
                        .push("UPDATE host_spaces SET owner_account_id = ")
                        .bind(owner_str.as_str())
                        .push(" WHERE id = ")
                        .bind(space_id);
                    exec.execute(update).await?;
                }
                (false, Some(seq)) => {
                    let mut update = exec.sql();
                    update
                        .push("UPDATE host_spaces SET directory_synced_seq = ")
                        .bind(seq)
                        .push(" WHERE id = ")
                        .bind(space_id);
                    exec.execute(update).await?;
                }
                (false, None) => {}
            }
        }
        let mut members_q = exec.sql();
        members_q
            .push("SELECT account_id, role, subject FROM space_members WHERE space_id = ")
            .bind(space_id);
        let rows = exec.fetch_all(members_q).await?;
        let mut current_members: HashMap<String, (String, Option<String>)> =
            HashMap::with_capacity(rows.len());
        for row in rows {
            current_members.insert(
                row.get_str("account_id")?,
                (row.get_str("role")?, row.get_opt_str("subject")?),
            );
        }
        let now = Timestamp::now().as_microseconds();
        for (account, role) in roles {
            let account_str = account.to_string();
            let subject = self.subject_for(space_id, *account);
            if let Some((existing_role, existing_subject)) = current_members.get(&account_str)
                && existing_role == role
                && (subject.is_none() || existing_subject.as_deref() == subject.as_deref())
            {
                continue;
            }
            let mut upsert = exec.sql();
            upsert
                .insert_unscoped("space_members")
                .col("space_id", space_id)
                .col("account_id", account_str.as_str())
                .col("role", *role)
                .col("created_at", now)
                .col("subject", subject.as_deref())
                .finish()
                .push(
                    " ON CONFLICT(space_id, account_id) DO UPDATE SET \
                      role = excluded.role, \
                      subject = COALESCE(excluded.subject, space_members.subject)",
                );
            exec.execute(upsert).await?;
        }
        Ok(())
    }

    async fn space_role_in(
        exec: &mut DbExec<'_>,
        space_id: Id,
        account_id: Id,
    ) -> Result<Option<String>, HostError> {
        let mut q = exec.sql();
        q.push("SELECT CASE WHEN s.owner_account_id = ")
            .bind(account_id)
            .push(
                " THEN 'owner' ELSE m.role END \
                 FROM host_spaces s LEFT JOIN space_members m \
                   ON m.space_id = s.id AND m.account_id = ",
            )
            .bind(account_id)
            .push(" AND m.left_at IS NULL WHERE s.id = ")
            .bind(space_id);
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        Ok(row.col_opt_str(0)?)
    }

    /// Returns the cached role of one Account in one Space. The Owner row is
    /// authoritative when the explicit Membership row is absent.
    pub async fn space_role(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<Option<String>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        Self::space_role_in(&mut exec, space_id, account_id).await
    }

    /// Returns the active Members of one Space, Owner first. The Owner fallback
    /// keeps Spaces made before explicit Memberships readable.
    pub async fn space_members(&self, space_id: Id) -> Result<Vec<HostSpaceMember>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "WITH members AS (\
                 SELECT m.account_id, m.role, m.created_at AS joined_at, s.owner_account_id, \
                        m.subject \
                 FROM space_members m JOIN host_spaces s ON s.id = m.space_id \
                 WHERE m.space_id = ",
        )
        .bind(space_id)
        .push(
            " AND m.left_at IS NULL \
                 UNION ALL \
                 SELECT s.owner_account_id, 'owner', s.created_at, s.owner_account_id, \
                        CAST(NULL AS TEXT) \
                 FROM host_spaces s \
                 WHERE s.id = ",
        )
        .bind(space_id)
        .push(
            " AND NOT EXISTS (\
                       SELECT 1 FROM space_members m \
                       WHERE m.space_id = s.id AND m.account_id = s.owner_account_id \
                         AND m.left_at IS NULL)) \
              SELECT members.account_id, a.email, a.username, a.display_name, members.role, \
                     members.joined_at, a.is_operator, members.subject, \
                     EXISTS (\
                         SELECT 1 FROM host_authenticators auth \
                         WHERE auth.account_id = members.account_id AND auth.confirmed = 1\
                     ) AS has_authenticator \
             FROM members JOIN host_accounts a ON a.id = members.account_id \
             ORDER BY CASE WHEN members.account_id = members.owner_account_id THEN 0 ELSE 1 END, \
                      members.joined_at, members.account_id",
        );
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(space_member_from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Returns every Account that belongs to one Space, including the legacy
    /// Owner fallback when no explicit Membership row exists yet.
    pub async fn space_member_accounts(&self, space_id: Id) -> Result<Vec<Id>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT account_id FROM space_members WHERE space_id = ")
            .bind(space_id)
            .push(" AND left_at IS NULL UNION SELECT owner_account_id FROM host_spaces WHERE id = ")
            .bind(space_id);
        let rows = exec.fetch_all(q).await?;
        rows.into_iter()
            .map(|row| {
                row.col_str(0)?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))
            })
            .collect()
    }

    /// Makes an Account a Space member without changing an existing role.
    pub async fn ensure_space_member(
        &self,
        space_id: Id,
        account_id: Id,
        role: &str,
    ) -> Result<(), HostError> {
        if !matches!(role, "owner" | "admin" | "member") {
            return Err(HostError::Invalid("unknown Space role".to_owned()));
        }
        let subject = self.subject_for(space_id, account_id);
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.insert_unscoped("space_members")
                .col("space_id", space_id)
                .col("account_id", account_id)
                .col("role", role)
                .col("created_at", Timestamp::now().as_microseconds())
                .col("subject", subject.as_deref())
                .finish()
                .push(
                    " ON CONFLICT(space_id, account_id) DO UPDATE SET \
                      subject = excluded.subject \
                      WHERE space_members.subject IS NULL AND excluded.subject IS NOT NULL",
                );
            exec.execute(q).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Adds an active Account as a Member of an active Space without an invitation.
    pub async fn add_space_member(&self, space_id: Id, account_id: Id) -> Result<bool, HostError> {
        let mut tx = self.begin_write().await?;
        let now = Timestamp::now().as_microseconds();
        let result = async {
            let mut exec = tx.exec();
            let mut space_q = exec.sql();
            space_q
                .push("SELECT status FROM host_spaces WHERE id = ")
                .bind(space_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(space_q).await?.is_none() {
                return Err(HostError::SpaceNotFound);
            }
            let mut account_q = exec.sql();
            account_q
                .push("SELECT 1 FROM host_accounts WHERE id = ")
                .bind(account_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(account_q).await?.is_none() {
                return Err(HostError::AccountDisabled);
            }
            if space_membership_in(&mut exec, space_id, account_id)
                .await?
                .is_some()
            {
                return Ok(false);
            }
            let mut prev_q = exec.sql();
            prev_q
                .push(
                    "SELECT left_at, cleanup_completed_at FROM space_members \
                     WHERE space_id = ",
                )
                .bind(space_id)
                .push(" AND account_id = ")
                .bind(account_id);
            if let Some(prev) = exec.fetch_optional(prev_q).await?
                && prev.get_opt_i64("left_at")?.is_some()
                && prev.get_opt_i64("cleanup_completed_at")?.is_none()
            {
                return Err(HostError::MembershipCleanupPending);
            }
            let subject = self.subject_for(space_id, account_id);
            let mut upsert = exec.sql();
            upsert
                .insert_unscoped("space_members")
                .col("space_id", space_id)
                .col("account_id", account_id)
                .col("role", "member")
                .col("created_at", now)
                .col("subject", subject.as_deref())
                .finish()
                .push(
                    " ON CONFLICT(space_id, account_id) DO UPDATE SET \
                      role = 'member', created_at = excluded.created_at, \
                      left_at = NULL, cleanup_completed_at = NULL, \
                      subject = COALESCE(excluded.subject, space_members.subject)",
                );
            exec.execute(upsert).await?;
            Ok(true)
        }
        .await;
        match result {
            Ok(added) => {
                tx.commit().await?;
                Ok(added)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    // -------------------------------------------------------------------------
    // Space Invitations & Registration
    // -------------------------------------------------------------------------

    /// Creates one Space invitation and returns its bearer token once.
    ///
    /// The token is derived from the Deployment key and the new invitation's
    /// identifier, so the database stores only its digest.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_space_invitation(
        &self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&str>,
        max_uses: u32,
        landing_kind: Option<&str>,
        landing_id: Option<Id>,
        token_key: &[u8; 32],
    ) -> Result<(String, HostSpaceInvitation), HostError> {
        let (token, invitation) = self
            .create_space_invitation_impl(
                created_by,
                space_id,
                ttl,
                label,
                max_uses,
                landing_kind,
                landing_id,
                None,
                token_key,
            )
            .await?;
        Ok((
            token.ok_or(HostError::Invitation("the invitation was not created"))?,
            invitation,
        ))
    }

    /// Creates one invitation for an explicit request id. A replay returns the
    /// stored row without its secret; without a request id every call is new.
    /// The Space row lock serializes retries across Host replicas.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_space_invitation_idempotent(
        &self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&str>,
        max_uses: u32,
        landing_kind: Option<&str>,
        landing_id: Option<Id>,
        requested_id: Option<Id>,
        token_key: &[u8; 32],
    ) -> Result<(Option<String>, HostSpaceInvitation), HostError> {
        self.create_space_invitation_impl(
            created_by,
            space_id,
            ttl,
            label,
            max_uses,
            landing_kind,
            landing_id,
            requested_id,
            token_key,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn create_space_invitation_impl(
        &self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&str>,
        max_uses: u32,
        landing_kind: Option<&str>,
        landing_id: Option<Id>,
        requested_id: Option<Id>,
        token_key: &[u8; 32],
    ) -> Result<(Option<String>, HostSpaceInvitation), HostError> {
        let label = normalize_invitation_label(label)?;
        let max_uses = validate_space_invitation_max_uses(max_uses)?;
        let (landing_kind, landing_id) = normalize_invitation_landing(landing_kind, landing_id)?;
        let now = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            let mut lock_space = exec.sql();
            lock_space
                .push("SELECT id FROM host_spaces WHERE id = ")
                .bind(space_id)
                .for_update();
            if exec.fetch_optional(lock_space).await?.is_none() {
                return Err(HostError::Invitation("the Space is no longer available"));
            }
            let mut allowed_q = exec.sql();
            allowed_q
                .push("SELECT 1 FROM host_spaces s WHERE s.id = ")
                .bind(space_id)
                .push(" AND (s.owner_account_id = ")
                .bind(created_by)
                .push(
                    " OR EXISTS (SELECT 1 FROM space_members m WHERE m.space_id = s.id \
                       AND m.account_id = ",
                )
                .bind(created_by)
                .push(" AND m.left_at IS NULL AND m.role IN ('owner', 'admin')))");
            if exec.fetch_optional(allowed_q).await?.is_none() {
                return Err(HostError::Invitation("the Space is no longer available"));
            }
            if let Some(requested_id) = requested_id {
                let mut existing_q = exec.sql();
                push_select_space_invitations(&mut existing_q);
                existing_q.push(" WHERE id = ").bind(requested_id);
                if let Some(row) = exec.fetch_optional(existing_q).await? {
                    let invitation = space_invitation_from_row(&row)?;
                    if invitation.space_id != space_id
                        || invitation.created_by != created_by
                        || invitation.label != label
                        || invitation.max_uses != max_uses
                        || invitation.kind != SpaceInvitationKind::Link
                        || invitation.landing_kind.as_deref() != landing_kind
                        || invitation.landing_id != landing_id
                    {
                        return Err(HostError::Invitation(
                            "the request_id was used for a different invitation",
                        ));
                    }
                    return Ok((None, invitation));
                }
            }
            let id = requested_id.unwrap_or_default();
            let token = space_invitation_token(token_key, id)?;
            let token_hash = hash_token(&token);
            let expires_at = now
                .checked_add(i64::try_from(ttl.as_micros()).unwrap_or(i64::MAX))
                .ok_or(HostError::Invitation("the invitation lifetime is too long"))?;
            let mut insert = exec.sql();
            insert
                .push(
                    "INSERT INTO space_invitations \
                     (id, token_hash, space_id, created_by, created_at, expires_at, revoked_at, \
                      label, max_uses, use_count, landing_kind, landing_id) \
                     VALUES (",
                )
                .bind(id)
                .push(", ")
                .bind(&token_hash)
                .push(", ")
                .bind(space_id)
                .push(", ")
                .bind(created_by)
                .push(", ")
                .bind(now)
                .push(", ")
                .bind(expires_at)
                .push(", NULL, ")
                .bind(label.as_deref())
                .push(", ")
                .bind(i64::from(max_uses))
                .push(", 0, ")
                .bind(landing_kind)
                .push(", ")
                .bind(landing_id)
                .push(")");
            exec.execute(insert).await?;
            Ok((
                Some(token),
                HostSpaceInvitation {
                    id,
                    space_id,
                    created_by,
                    created_at: now,
                    expires_at,
                    used_at: None,
                    used_by: None,
                    revoked_at: None,
                    label,
                    max_uses,
                    use_count: 0,
                    recipient: None,
                    declined_at: None,
                    kind: SpaceInvitationKind::Link,
                    landing_kind: landing_kind.map(str::to_owned),
                    landing_id,
                },
            ))
        }
        .await;
        match result {
            Ok(answer) => {
                tx.commit().await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Returns one Space's invitation metadata, newest first. The bearer token
    /// and its hash never leave the database.
    pub async fn list_space_invitations(
        &self,
        space_id: Id,
    ) -> Result<Vec<HostSpaceInvitationSummary>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_space_invitations(&mut q);
        q.push(" WHERE space_id = ")
            .bind(space_id)
            .push(" ORDER BY created_at DESC, id");
        let rows = exec.fetch_all(q).await?;
        let now = Timestamp::now().as_microseconds();
        rows.iter()
            .map(space_invitation_from_row)
            .map(|invitation| {
                let invitation = invitation?;
                let status = invitation.status(now);
                Ok(HostSpaceInvitationSummary {
                    id: invitation.id,
                    created_by: invitation.created_by,
                    created_at: invitation.created_at,
                    expires_at: invitation.expires_at,
                    used_at: invitation.used_at,
                    revoked_at: invitation.revoked_at,
                    label: invitation.label,
                    max_uses: invitation.max_uses,
                    use_count: invitation.use_count,
                    status,
                    recipient: invitation.recipient,
                    declined_at: invitation.declined_at,
                    kind: invitation.kind,
                    landing_kind: invitation.landing_kind,
                    landing_id: invitation.landing_id,
                })
            })
            .collect()
    }

    /// Revokes one unused invitation in a Space. Expired invitations may also
    /// be marked revoked; used and already-revoked invitations are refused.
    pub async fn revoke_space_invitation(
        &self,
        space_id: Id,
        invitation_id: Id,
    ) -> Result<bool, HostError> {
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            let mut update = exec.sql();
            update
                .push("UPDATE space_invitations SET revoked_at = ")
                .bind(Timestamp::now().as_microseconds())
                .push(" WHERE id = ")
                .bind(invitation_id)
                .push(" AND space_id = ")
                .bind(space_id)
                .push(" AND used_at IS NULL AND revoked_at IS NULL AND declined_at IS NULL");
            if exec.execute(update).await? != 0 {
                return Ok(true);
            }
            let mut exists_q = exec.sql();
            exists_q
                .push("SELECT 1 FROM space_invitations WHERE id = ")
                .bind(invitation_id)
                .push(" AND space_id = ")
                .bind(space_id);
            if exec.fetch_optional(exists_q).await?.is_some() {
                Err(HostError::InvitationNotPending)
            } else {
                Ok(false)
            }
        }
        .await;
        match result {
            Ok(revoked) => {
                tx.commit().await?;
                Ok(revoked)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Creates one direct Space invitation addressed to a normalized recipient
    /// (an email address or username).
    ///
    /// A direct invitation has no bearer token, admits exactly one Account, and
    /// lives at most once per recipient in a Space. The Space row lock
    /// serializes creation across Host replicas, so the live check between the
    /// lock and the insert cannot race. A replayed `requested_id` returns the
    /// stored row; the same id with different content is refused.
    pub async fn create_direct_space_invitation(
        &self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&str>,
        recipient: &str,
        requested_id: Option<Id>,
    ) -> Result<HostSpaceInvitation, HostError> {
        let label = normalize_invitation_label(label)?;
        if recipient.is_empty() {
            return Err(HostError::Invalid(
                "enter a valid recipient for the invitation".to_owned(),
            ));
        }
        let now = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let result = async {
            let mut exec = tx.exec();
            let mut lock_space = exec.sql();
            lock_space
                .push("SELECT status FROM host_spaces WHERE id = ")
                .bind(space_id)
                .for_update();
            let Some(locked) = exec.fetch_optional(lock_space).await? else {
                return Err(HostError::Invitation("the Space is no longer available"));
            };
            if locked.col_str(0)? != "active" {
                return Err(HostError::Invitation("the Space is no longer available"));
            }
            let mut allowed_q = exec.sql();
            allowed_q
                .push("SELECT 1 FROM host_spaces s WHERE s.id = ")
                .bind(space_id)
                .push(" AND (s.owner_account_id = ")
                .bind(created_by)
                .push(
                    " OR EXISTS (SELECT 1 FROM space_members m WHERE m.space_id = s.id \
                       AND m.account_id = ",
                )
                .bind(created_by)
                .push(" AND m.left_at IS NULL AND m.role IN ('owner', 'admin')))");
            if exec.fetch_optional(allowed_q).await?.is_none() {
                return Err(HostError::Invitation("the Space is no longer available"));
            }
            if let Some(requested_id) = requested_id {
                let mut existing_q = exec.sql();
                push_select_space_invitations(&mut existing_q);
                existing_q.push(" WHERE id = ").bind(requested_id);
                if let Some(row) = exec.fetch_optional(existing_q).await? {
                    let invitation = space_invitation_from_row(&row)?;
                    if invitation.space_id != space_id
                        || invitation.created_by != created_by
                        || invitation.label != label
                        || invitation.kind != SpaceInvitationKind::Direct
                        || invitation.recipient.as_deref() != Some(recipient)
                    {
                        return Err(HostError::Invitation(
                            "the request_id was used for a different invitation",
                        ));
                    }
                    return Ok(invitation);
                }
            }
            let mut member_q = exec.sql();
            member_q
                .push(
                    "SELECT 1 FROM host_accounts a \
                     WHERE (a.email = ",
                )
                .bind(recipient)
                .push(" OR a.username = ")
                .bind(recipient)
                .push(") AND (a.id = (SELECT owner_account_id FROM host_spaces WHERE id = ")
                .bind(space_id)
                .push(") OR EXISTS (SELECT 1 FROM space_members m WHERE m.space_id = ")
                .bind(space_id)
                .push(" AND m.account_id = a.id AND m.left_at IS NULL))");
            if exec.fetch_optional(member_q).await?.is_some() {
                return Err(HostError::RecipientAlreadyMember);
            }
            let mut pending_q = exec.sql();
            pending_q
                .push(
                    "SELECT 1 FROM space_invitations \
                     WHERE space_id = ",
                )
                .bind(space_id)
                .push(" AND recipient_identifier = ")
                .bind(recipient)
                .push(
                    " AND token_hash IS NULL AND used_at IS NULL AND revoked_at IS NULL \
                      AND declined_at IS NULL AND expires_at > ",
                )
                .bind(now)
                .push(" AND (max_uses = 0 OR use_count < max_uses)");
            if exec.fetch_optional(pending_q).await?.is_some() {
                return Err(HostError::InvitationAlreadyPending);
            }
            let mut limit_q = exec.sql();
            limit_q
                .push(
                    "SELECT COUNT(*) FROM space_invitations \
                     WHERE space_id = ",
                )
                .bind(space_id)
                .push(
                    " AND token_hash IS NULL AND used_at IS NULL AND revoked_at IS NULL \
                       AND declined_at IS NULL AND expires_at > ",
                )
                .bind(now)
                .push(" AND (max_uses = 0 OR use_count < max_uses)");
            let pending = exec.fetch_i64(limit_q).await?;
            if pending >= i64::from(MAX_PENDING_DIRECT_INVITATIONS) {
                return Err(HostError::InvitationLimitReached);
            }
            let id = requested_id.unwrap_or_default();
            let expires_at = now
                .checked_add(i64::try_from(ttl.as_micros()).unwrap_or(i64::MAX))
                .ok_or(HostError::Invitation("the invitation lifetime is too long"))?;
            let mut insert = exec.sql();
            insert
                .push(
                    "INSERT INTO space_invitations \
                     (id, token_hash, space_id, created_by, created_at, expires_at, revoked_at, \
                      label, max_uses, use_count, recipient_identifier, declined_at) \
                     VALUES (",
                )
                .bind(id)
                .push(", NULL, ")
                .bind(space_id)
                .push(", ")
                .bind(created_by)
                .push(", ")
                .bind(now)
                .push(", ")
                .bind(expires_at)
                .push(", NULL, ")
                .bind(label.as_deref())
                .push(", 1, 0, ")
                .bind(recipient)
                .push(", NULL)");
            exec.execute(insert).await.map_err(|error| {
                if is_unique_violation(&error) {
                    HostError::InvitationAlreadyPending
                } else {
                    error.into()
                }
            })?;
            Ok(HostSpaceInvitation {
                id,
                space_id,
                created_by,
                created_at: now,
                expires_at,
                used_at: None,
                used_by: None,
                revoked_at: None,
                label,
                max_uses: 1,
                use_count: 0,
                recipient: Some(recipient.to_owned()),
                declined_at: None,
                kind: SpaceInvitationKind::Direct,
                landing_kind: None,
                landing_id: None,
            })
        }
        .await;
        match result {
            Ok(invitation) => {
                tx.commit().await?;
                Ok(invitation)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Lists the live direct invitations addressed to `recipient`, newest
    /// first, with the Space name and inviter each reveals.
    pub async fn received_space_invitations(
        &self,
        recipient: &str,
        now: i64,
    ) -> Result<Vec<ReceivedSpaceInvitationRow>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT i.id, i.space_id, i.created_by, i.created_at, i.expires_at, i.used_at, \
                    i.used_by, i.revoked_at, i.label, i.max_uses, i.use_count, i.token_hash, \
                    i.recipient_identifier, i.declined_at, i.landing_kind, i.landing_id, \
                    s.name AS space_name, s.address AS space_address, \
                    a.display_name AS inviter_display_name, a.username AS inviter_username, \
                    a.email AS inviter_email \
             FROM space_invitations i \
             JOIN host_spaces s ON s.id = i.space_id AND s.status = 'active' \
             JOIN host_accounts a ON a.id = i.created_by \
             WHERE i.recipient_identifier = ",
        )
        .bind(recipient);
        push_received_invitation_where(&mut q, now);
        q.push(" ORDER BY i.created_at DESC, i.id DESC");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(received_space_invitation_from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Counts the live direct invitations addressed to `recipient`.
    pub async fn count_received_space_invitations(
        &self,
        recipient: &str,
        now: i64,
    ) -> Result<u32, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT COUNT(*) FROM space_invitations i \
             JOIN host_spaces s ON s.id = i.space_id AND s.status = 'active' \
             WHERE i.recipient_identifier = ",
        )
        .bind(recipient);
        push_received_invitation_where(&mut q, now);
        let count = exec.fetch_i64(q).await?;
        Ok(u32::try_from(count).unwrap_or(0))
    }

    /// Returns one Space invitation without its bearer token, whether it is
    /// unused, used, or expired.
    pub async fn space_invitation(
        &self,
        token: &str,
    ) -> Result<Option<HostSpaceInvitation>, HostError> {
        let token_hash = hash_token(token);
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_space_invitations(&mut q);
        q.push(" WHERE token_hash = ").bind(&token_hash);
        let row = exec.fetch_optional(q).await?;
        row.as_ref()
            .map(space_invitation_from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Returns one Space invitation by identifier without its bearer token,
    /// whether it is unused, used, or expired.
    pub async fn space_invitation_by_id(
        &self,
        invitation_id: Id,
    ) -> Result<Option<HostSpaceInvitation>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        push_select_space_invitations(&mut q);
        q.push(" WHERE id = ").bind(invitation_id);
        let row = exec.fetch_optional(q).await?;
        row.as_ref()
            .map(space_invitation_from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Returns the stored digest of one invitation's bearer token, if it has
    /// one. A direct invitation has none.
    pub async fn space_invitation_token_hash(
        &self,
        invitation_id: Id,
    ) -> Result<Option<[u8; 32]>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT token_hash FROM space_invitations WHERE id = ")
            .bind(invitation_id);
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        let Some(bytes) = row.get_opt_bytes("token_hash")? else {
            return Ok(None);
        };
        bytes
            .try_into()
            .map(Some)
            .map_err(|_| HostError::Invalid("the invitation token is malformed".to_owned()))
    }

    /// Returns one unused, unexpired invitation to an active Space without
    /// exposing its bearer token.
    pub async fn live_space_invitation(
        &self,
        token: &str,
    ) -> Result<Option<HostSpaceInvitation>, HostError> {
        let token_hash = hash_token(token);
        let now = Timestamp::now().as_microseconds();
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT i.id, i.space_id, i.created_by, i.created_at, i.expires_at, i.used_at, \
                    i.used_by, i.revoked_at, i.label, i.max_uses, i.use_count, i.token_hash, \
                    i.recipient_identifier, i.declined_at, i.landing_kind, i.landing_id \
             FROM space_invitations i \
             JOIN host_spaces s ON s.id = i.space_id AND s.status = 'active' \
             WHERE i.token_hash = ",
        )
        .bind(&token_hash)
        .push(
            " AND i.used_at IS NULL AND i.revoked_at IS NULL \
              AND (i.max_uses = 0 OR i.use_count < i.max_uses) AND i.expires_at > ",
        )
        .bind(now);
        let row = exec.fetch_optional(q).await?;
        row.as_ref()
            .map(space_invitation_from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Returns the Account that consumed one invitation, if any.
    pub async fn space_invitation_used_by(&self, token: &str) -> Result<Option<Id>, HostError> {
        let token_hash = hash_token(token);
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT used_by FROM space_invitations WHERE token_hash = ")
            .bind(&token_hash)
            .push(" AND used_at IS NOT NULL");
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        row.col_opt_str(0)?
            .map(|id| {
                id.parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))
            })
            .transpose()
    }

    /// Returns an invitation's Space, inviter, expiry, and used state without
    /// consuming it or returning its bearer token.
    pub async fn space_invitation_info(
        &self,
        token: &str,
    ) -> Result<Option<SpaceInvitationLookup>, HostError> {
        let token_hash = hash_token(token);
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT space_id, created_by, expires_at, used_at, revoked_at \
             FROM space_invitations WHERE token_hash = ",
        )
        .bind(&token_hash)
        .push(" AND revoked_at IS NULL");
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        Ok(Some((
            row.get_id("space_id")?,
            row.get_id("created_by")?,
            row.get_i64("expires_at")?,
            row.get_opt_i64("used_at")?.is_some(),
        )))
    }

    /// Admits an existing Account to a Space and consumes the invitation in
    /// one transaction.
    ///
    /// Returns the invitation after this acceptance and whether it inserted a
    /// new Membership. A plain invitation leaves a live invitation pending
    /// for an existing Member; a landing invitation consumes one use so a
    /// finite link cannot grant unlimited landing authority.
    pub async fn accept_space_invitation(
        &self,
        token: &str,
        account_id: Id,
    ) -> Result<(HostSpaceInvitation, bool), HostError> {
        let accepted = self
            .accept_space_invitation_outcome(token, account_id)
            .await?;
        Ok((accepted.invitation, accepted.inserted))
    }

    /// Accepts one invitation link and reports whether its landing target
    /// must be applied now.
    pub(crate) async fn accept_space_invitation_outcome(
        &self,
        token: &str,
        account_id: Id,
    ) -> Result<AcceptedSpaceInvitation, HostError> {
        self.accept_space_invitation_ref(
            SpaceInvitationRef::TokenHash(hash_token(token)),
            account_id,
        )
        .await
    }

    /// Admits an existing Account to the Space of the invitation with this
    /// identifier, applying the checks and consumption of
    /// [`Self::accept_space_invitation`].
    pub async fn accept_space_invitation_by_id(
        &self,
        invitation_id: Id,
        account_id: Id,
    ) -> Result<(HostSpaceInvitation, bool), HostError> {
        let accepted = self
            .accept_space_invitation_by_id_outcome(invitation_id, account_id)
            .await?;
        Ok((accepted.invitation, accepted.inserted))
    }

    /// Accepts one invitation by identifier and reports whether its landing
    /// target must be applied now.
    pub(crate) async fn accept_space_invitation_by_id_outcome(
        &self,
        invitation_id: Id,
        account_id: Id,
    ) -> Result<AcceptedSpaceInvitation, HostError> {
        self.accept_space_invitation_ref(SpaceInvitationRef::Id(invitation_id), account_id)
            .await
    }

    async fn accept_space_invitation_ref(
        &self,
        key: SpaceInvitationRef,
        account_id: Id,
    ) -> Result<AcceptedSpaceInvitation, HostError> {
        let mut tx = self.begin_write().await?;
        let now = Timestamp::now().as_microseconds();
        let result = async {
            let mut exec = tx.exec();
            let mut inv_q = exec.sql();
            push_select_space_invitations(&mut inv_q);
            push_space_invitation_where(&mut inv_q, &key);
            // Only a bearer-link invitation is consumed through a token or the
            // Desktop handoff; a direct invitation is accepted from its
            // recipient's inbox, where the recipient is checked.
            inv_q.push(" AND token_hash IS NOT NULL").for_update();
            let row = exec
                .fetch_optional(inv_q)
                .await?
                .ok_or(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ))?;
            let mut invitation = space_invitation_from_row(&row)?;
            if invitation.revoked_at.is_some() || invitation.declined_at.is_some() {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let mut space_q = exec.sql();
            space_q
                .push("SELECT status FROM host_spaces WHERE id = ")
                .bind(invitation.space_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(space_q).await?.is_none() {
                return Err(HostError::Invitation("the Space is no longer available"));
            }
            let mut account_q = exec.sql();
            account_q
                .push("SELECT 1 FROM host_accounts WHERE id = ")
                .bind(account_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(account_q).await?.is_none() {
                return Err(HostError::Invitation("the Account is no longer available"));
            }
            let member = space_membership_in(&mut exec, invitation.space_id, account_id).await?;
            if invitation.expires_at <= now {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let has_landing = invitation.landing_kind.is_some();
            if invitation.is_exhausted() {
                if invitation.used_by == Some(account_id) && member.is_some() {
                    return Ok(AcceptedSpaceInvitation {
                        invitation,
                        inserted: false,
                        apply_landing: has_landing,
                    });
                }
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            if member.is_some() {
                if !has_landing {
                    return Ok(AcceptedSpaceInvitation {
                        invitation,
                        inserted: false,
                        apply_landing: false,
                    });
                }
                // An existing Member redeeming a live landing invitation
                // consumes one use exactly like a joining Member, so a
                // finite link cannot grant unlimited landing authority.
                consume_space_invitation_in(&mut exec, &key, account_id, now, &mut invitation)
                    .await?;
                return Ok(AcceptedSpaceInvitation {
                    invitation,
                    inserted: false,
                    apply_landing: true,
                });
            }
            let mut prev_q = exec.sql();
            prev_q
                .push(
                    "SELECT left_at, cleanup_completed_at FROM space_members \
                     WHERE space_id = ",
                )
                .bind(invitation.space_id)
                .push(" AND account_id = ")
                .bind(account_id);
            if let Some(prev) = exec.fetch_optional(prev_q).await? {
                let left_at = prev.get_opt_i64("left_at")?;
                let cleaned = prev.get_opt_i64("cleanup_completed_at")?;
                if left_at.is_some() && cleaned.is_none() {
                    return Err(HostError::MembershipCleanupPending);
                }
                if left_at.is_some_and(|left_at| invitation.created_at <= left_at) {
                    return Err(HostError::Invitation(
                        "the invitation is not valid or has expired",
                    ));
                }
            }
            let subject = self.subject_for(invitation.space_id, account_id);
            let mut upsert = exec.sql();
            upsert
                .insert_unscoped("space_members")
                .col("space_id", invitation.space_id)
                .col("account_id", account_id)
                .col("role", "member")
                .col("created_at", now)
                .col("subject", subject.as_deref())
                .finish()
                .push(
                    " ON CONFLICT(space_id, account_id) DO UPDATE SET \
                      role = 'member', created_at = excluded.created_at, \
                      left_at = NULL, cleanup_completed_at = NULL, \
                      subject = COALESCE(excluded.subject, space_members.subject)",
                );
            exec.execute(upsert).await?;
            consume_space_invitation_in(&mut exec, &key, account_id, now, &mut invitation).await?;
            Ok(AcceptedSpaceInvitation {
                invitation,
                inserted: true,
                apply_landing: has_landing,
            })
        }
        .await;
        match result {
            Ok(answer) => {
                tx.commit().await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Accepts one direct Space invitation addressed to `recipient`.
    ///
    /// Runs in one transaction: the invitation row is locked, matched against
    /// its recipient, and consumed; a missing Membership is inserted as
    /// `member`. Its Space must be active. The Account that already consumed
    /// the invitation may retry, which returns without another Membership
    /// write. Concurrent accepts serialize on the invitation row and its
    /// conditional update, so only one consumes it.
    pub async fn accept_received_space_invitation(
        &self,
        invitation_id: Id,
        account_id: Id,
        recipient: &str,
    ) -> Result<(HostSpaceInvitation, bool), HostError> {
        let mut tx = self.begin_write().await?;
        let now = Timestamp::now().as_microseconds();
        let result = async {
            let mut exec = tx.exec();
            let mut inv_q = exec.sql();
            push_select_space_invitations(&mut inv_q);
            inv_q
                .push(" WHERE id = ")
                .bind(invitation_id)
                .push(" AND recipient_identifier = ")
                .bind(recipient)
                .for_update();
            let row = exec
                .fetch_optional(inv_q)
                .await?
                .ok_or(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ))?;
            let mut invitation = space_invitation_from_row(&row)?;
            if invitation.kind != SpaceInvitationKind::Direct {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            if invitation.revoked_at.is_some() || invitation.declined_at.is_some() {
                return Err(HostError::InvitationNotPending);
            }
            let mut space_q = exec.sql();
            space_q
                .push("SELECT status FROM host_spaces WHERE id = ")
                .bind(invitation.space_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(space_q).await?.is_none() {
                return Err(HostError::Invitation("no such Space"));
            }
            let mut account_q = exec.sql();
            account_q
                .push("SELECT 1 FROM host_accounts WHERE id = ")
                .bind(account_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(account_q).await?.is_none() {
                return Err(HostError::Invitation("the Account is no longer available"));
            }
            let member = space_membership_in(&mut exec, invitation.space_id, account_id).await?;
            if invitation.used_at.is_some() {
                if invitation.used_by == Some(account_id) && member.is_some() {
                    return Ok((invitation, false));
                }
                return Err(HostError::InvitationNotPending);
            }
            if invitation.expires_at <= now {
                return Err(HostError::InvitationNotPending);
            }
            let inserted = if member.is_some() {
                false
            } else {
                let mut prev_q = exec.sql();
                prev_q
                    .push(
                        "SELECT left_at, cleanup_completed_at FROM space_members \
                         WHERE space_id = ",
                    )
                    .bind(invitation.space_id)
                    .push(" AND account_id = ")
                    .bind(account_id);
                if let Some(prev) = exec.fetch_optional(prev_q).await? {
                    let left_at = prev.get_opt_i64("left_at")?;
                    let cleaned = prev.get_opt_i64("cleanup_completed_at")?;
                    if left_at.is_some() && cleaned.is_none() {
                        return Err(HostError::MembershipCleanupPending);
                    }
                    if left_at.is_some_and(|left_at| invitation.created_at <= left_at) {
                        return Err(HostError::Invitation(
                            "the invitation is not valid or has expired",
                        ));
                    }
                }
                let subject = self.subject_for(invitation.space_id, account_id);
                let mut upsert = exec.sql();
                upsert
                    .insert_unscoped("space_members")
                    .col("space_id", invitation.space_id)
                    .col("account_id", account_id)
                    .col("role", "member")
                    .col("created_at", now)
                    .col("subject", subject.as_deref())
                    .finish()
                    .push(
                        " ON CONFLICT(space_id, account_id) DO UPDATE SET \
                          role = 'member', created_at = excluded.created_at, \
                          left_at = NULL, cleanup_completed_at = NULL, \
                          subject = COALESCE(excluded.subject, space_members.subject)",
                    );
                exec.execute(upsert).await?;
                true
            };
            let mut consume = exec.sql();
            consume
                .push("UPDATE space_invitations SET used_at = ")
                .bind(now)
                .push(", used_by = ")
                .bind(account_id)
                .push(", use_count = 1 WHERE id = ")
                .bind(invitation.id)
                .push(
                    " AND token_hash IS NULL AND used_at IS NULL \
                        AND revoked_at IS NULL AND declined_at IS NULL",
                );
            if exec.execute(consume).await? == 0 {
                return Err(HostError::InvitationNotPending);
            }
            invitation.used_at = Some(now);
            invitation.used_by = Some(account_id);
            invitation.use_count = 1;
            Ok((invitation, inserted))
        }
        .await;
        match result {
            Ok(answer) => {
                tx.commit().await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    /// Declines one direct Space invitation addressed to `recipient`.
    ///
    /// Declining an already-declined invitation succeeds; a used, revoked, or
    /// expired invitation is no longer pending and is refused with
    /// [`HostError::InvitationNotPending`]. An unknown invitation, or one
    /// addressed to someone else, is reported as invalid.
    pub async fn decline_received_space_invitation(
        &self,
        invitation_id: Id,
        account_id: Id,
        recipient: &str,
    ) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        let now = Timestamp::now().as_microseconds();
        let result = async {
            let mut exec = tx.exec();
            let mut inv_q = exec.sql();
            push_select_space_invitations(&mut inv_q);
            inv_q
                .push(" WHERE id = ")
                .bind(invitation_id)
                .push(" AND recipient_identifier = ")
                .bind(recipient)
                .for_update();
            let row = exec
                .fetch_optional(inv_q)
                .await?
                .ok_or(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ))?;
            let invitation = space_invitation_from_row(&row)?;
            if invitation.kind != SpaceInvitationKind::Direct {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let mut space_q = exec.sql();
            space_q
                .push("SELECT status FROM host_spaces WHERE id = ")
                .bind(invitation.space_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(space_q).await?.is_none() {
                return Err(HostError::Invitation("no such Space"));
            }
            let mut account_q = exec.sql();
            account_q
                .push("SELECT 1 FROM host_accounts WHERE id = ")
                .bind(account_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(account_q).await?.is_none() {
                return Err(HostError::Invitation("the Account is no longer available"));
            }
            if invitation.declined_at.is_some() {
                return Ok(());
            }
            if invitation.used_at.is_some() || invitation.revoked_at.is_some() {
                return Err(HostError::InvitationNotPending);
            }
            if invitation.expires_at <= now {
                return Err(HostError::InvitationNotPending);
            }
            let mut update = exec.sql();
            update
                .push("UPDATE space_invitations SET declined_at = ")
                .bind(now)
                .push(" WHERE id = ")
                .bind(invitation_id)
                .push(
                    " AND token_hash IS NULL AND used_at IS NULL \
                      AND revoked_at IS NULL AND declined_at IS NULL",
                );
            if exec.execute(update).await? == 0 {
                return Err(HostError::InvitationNotPending);
            }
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

    /// Creates an Account, Membership, and root Session from one Space
    /// invitation in a single write transaction. The email code is spent in
    /// the same transaction, so any later failure restores it unchanged.
    #[allow(clippy::too_many_arguments)]
    pub async fn register_space_account(
        &self,
        token: &str,
        email: &str,
        display_name: &str,
        password_hash: &str,
        session_hash: &[u8; 32],
        email_code: Option<&str>,
        require_code: bool,
        identity: Option<(&str, &str)>,
    ) -> Result<(HostAccount, HostSession, Id), HostError> {
        self.register_space_account_with_identity(
            token,
            Some(email),
            None,
            display_name,
            password_hash,
            session_hash,
            email_code,
            require_code,
            identity,
        )
        .await
    }

    /// Creates a Local Account, Membership, and root Session from one Space
    /// invitation in a single write transaction.
    pub async fn register_local_space_account(
        &self,
        token: &str,
        username: &str,
        display_name: &str,
        password_hash: &str,
        session_hash: &[u8; 32],
    ) -> Result<(HostAccount, HostSession, Id), HostError> {
        self.register_space_account_with_identity(
            token,
            None,
            Some(username),
            display_name,
            password_hash,
            session_hash,
            None,
            false,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn register_space_account_with_identity(
        &self,
        token: &str,
        email: Option<&str>,
        username: Option<&str>,
        display_name: &str,
        password_hash: &str,
        session_hash: &[u8; 32],
        email_code: Option<&str>,
        require_code: bool,
        identity: Option<(&str, &str)>,
    ) -> Result<(HostAccount, HostSession, Id), HostError> {
        let email = email.map(normalize_email).transpose()?;
        let username = username.map(normalize_username).transpose()?;
        if email.is_some() {
            Self::validate_signup(email.as_deref().unwrap_or_default(), display_name)?;
        } else {
            Self::validate_local_signup(username.as_deref().unwrap_or_default(), display_name)?;
        }
        let display_name = display_name.trim();
        let token_hash = hash_token(token);
        // The address is verified when an Email code proved it or when an
        // identity provider did; the row and the answer share one value.
        let email_verified_row = require_code || identity.is_some();
        let id = Id::new();
        let session_id = Id::new();
        let mut tx = self.begin_write().await?;
        let now = Timestamp::now().as_microseconds();
        let result = async {
            let mut exec = tx.exec();
            let mut inv_q = exec.sql();
            push_select_space_invitations(&mut inv_q);
            inv_q
                .push(" WHERE token_hash = ")
                .bind(&token_hash)
                .for_update();
            let row = exec
                .fetch_optional(inv_q)
                .await?
                .ok_or(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ))?;
            let invitation = space_invitation_from_row(&row)?;
            if invitation.revoked_at.is_some() {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let mut space_q = exec.sql();
            space_q
                .push("SELECT status FROM host_spaces WHERE id = ")
                .bind(invitation.space_id)
                .push(" AND status = 'active'");
            if exec.fetch_optional(space_q).await?.is_none() {
                return Err(HostError::Invitation("the Space is no longer available"));
            }
            if invitation.is_exhausted() || invitation.expires_at <= now {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            if let Some(email) = &email {
                let mut email_q = exec.sql();
                email_q
                    .push("SELECT 1 FROM host_accounts WHERE email = ")
                    .bind(email.as_str());
                if exec.fetch_optional(email_q).await?.is_some() {
                    return Err(HostError::AccountExists);
                }
            }
            if let Some(username) = &username {
                let mut user_q = exec.sql();
                user_q
                    .push("SELECT 1 FROM host_accounts WHERE ")
                    .lower_username("username")
                    .push(" = ")
                    .bind(username.as_str());
                if exec.fetch_optional(user_q).await?.is_some() {
                    return Err(HostError::UsernameTaken);
                }
            }
            if require_code
                && let Some(email) = &email
                && !super::accounts::verify_code_tx(
                    &mut exec,
                    &space_invitation_code_purpose(invitation.id),
                    email,
                    email_code.unwrap_or_default(),
                    now,
                )
                .await?
            {
                return Err(HostError::Invalid(
                    "the email code is not valid or has expired".to_owned(),
                ));
            }
            let mut insert_account = exec.sql();
            insert_account
                .insert_unscoped("host_accounts")
                .col("id", id)
                .col("email", email.as_deref())
                .col("username", username.as_deref())
                .col("display_name", display_name)
                .col("password_hash", password_hash)
                .col("is_operator", 0_i64)
                .col("space_quota", 0_i64)
                // An identity provider proved this address, so the Account that
                // joins through one starts verified even though no Email code was
                // mailed.
                .col_flag("email_verified", email_verified_row)
                .col("created_at", now)
                .finish();
            if let Err(error) = exec.execute(insert_account).await {
                if is_unique_violation(&error) {
                    return Err(if username.is_some() {
                        HostError::UsernameTaken
                    } else {
                        HostError::AccountExists
                    });
                }
                return Err(error.into());
            }
            super::accounts::link_registered_identity(
                &mut exec,
                id,
                identity,
                email.as_deref(),
                now,
            )
            .await?;
            let subject = self.subject_for(invitation.space_id, id);
            let mut insert_member = exec.sql();
            insert_member
                .insert_unscoped("space_members")
                .col("space_id", invitation.space_id)
                .col("account_id", id)
                .col("role", "member")
                .col("created_at", now)
                .col("subject", subject.as_deref())
                .finish();
            exec.execute(insert_member).await?;

            let mut consume = exec.sql();
            consume
                .push(
                    "UPDATE space_invitations \
                     SET use_count = use_count + 1, \
                         used_at = CASE WHEN max_uses > 0 AND use_count + 1 >= max_uses THEN ",
                )
                .bind(now)
                .push(
                    " ELSE used_at END, \
                         used_by = CASE WHEN max_uses > 0 AND use_count + 1 >= max_uses THEN ",
                )
                .bind(id)
                .push(" ELSE used_by END WHERE token_hash = ")
                .bind(&token_hash)
                .push(
                    " AND used_at IS NULL AND revoked_at IS NULL \
                      AND (max_uses = 0 OR use_count < max_uses) AND expires_at > ",
                )
                .bind(now);
            if exec.execute(consume).await? == 0 {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let mut insert_session = exec.sql();
            insert_session
                .insert_unscoped("host_sessions")
                .col("id", session_id)
                .col("token_hash", session_hash)
                .col("account_id", id)
                .col("kind", "space-invitation")
                .col("name", "Space invitation")
                .col("created_at", now)
                .col("last_seen", now)
                .finish();
            exec.execute(insert_session).await?;

            Ok((
                HostAccount {
                    id,
                    email,
                    username,
                    email_verified: email_verified_row,
                    display_name: display_name.to_owned(),
                    is_operator: false,
                    space_quota: 0,
                    status: "active".to_owned(),
                    created_at: now,
                },
                HostSession {
                    id: session_id,
                    account_id: id,
                    kind: "space-invitation".to_owned(),
                    name: "Space invitation".to_owned(),
                    passkey_id: None,
                    created_at: now,
                    last_seen: now,
                },
                invitation.space_id,
            ))
        }
        .await;
        match result {
            Ok(answer) => {
                tx.commit().await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = tx.rollback().await;
                Err(error)
            }
        }
    }

    // -------------------------------------------------------------------------
    // Cross-Host locks & PostgreSQL cluster control hooks
    // -------------------------------------------------------------------------

    /// Returns the PostgreSQL control pool, when this deployment has one.
    #[cfg(feature = "postgres")]
    pub fn control_pool(&self) -> Option<sqlx::PgPool> {
        match &self.pool {
            StorePool::Sqlite(_) => None,
            StorePool::Postgres { control_pool, .. } => Some(control_pool.clone()),
        }
    }

    /// Takes the cross-process maintenance lease when the backend has one.
    pub async fn try_maintenance_lock(&self) -> Result<Option<HostMaintenanceLock>, HostError> {
        match &self.pool {
            StorePool::Sqlite(_) => Ok(Some(HostMaintenanceLock::Local)),
            #[cfg(feature = "postgres")]
            StorePool::Postgres { control_pool, .. } => {
                let mut transaction = control_pool.begin().await?;
                let acquired = DbExec::Postgres {
                    conn: &mut transaction,
                    space_id: None,
                }
                .try_lock(LockKey::HostMaintenance)
                .await?;
                if acquired {
                    Ok(Some(HostMaintenanceLock::Postgres {
                        _lease: transaction,
                    }))
                } else {
                    let _ = transaction.rollback().await;
                    Ok(None)
                }
            }
        }
    }

    /// Takes the cross-process maintenance lease for one compute pool.
    ///
    /// The default pool keeps the existing `(734_220_099, hashtext(schema))`
    /// lock key, so Pods of the previous release and this one stay mutually
    /// exclusive on the default pool. Every other pool adds its name to the
    /// hash input, so distinct pools run their maintenance concurrently.
    pub async fn try_pool_maintenance_lock(
        &self,
        compute_pool: &str,
    ) -> Result<Option<HostMaintenanceLock>, HostError> {
        match &self.pool {
            StorePool::Sqlite(_) => {
                let _ = compute_pool;
                Ok(Some(HostMaintenanceLock::Local))
            }
            #[cfg(feature = "postgres")]
            StorePool::Postgres { control_pool, .. } => {
                let mut transaction = control_pool.begin().await?;
                let acquired: bool = sqlx::query_scalar(
                    "SELECT pg_try_advisory_xact_lock(734_220_099, \
                       CASE WHEN $1 = $2 \
                            THEN hashtext(COALESCE(current_schema(), '')) \
                            ELSE hashtext(COALESCE(current_schema(), '') || ':' || $1) \
                       END)",
                )
                .bind(compute_pool)
                .bind(neha_host_api::store::default_compute_pool())
                .fetch_one(&mut *transaction)
                .await?;
                if acquired {
                    Ok(Some(HostMaintenanceLock::Postgres {
                        _lease: transaction,
                    }))
                } else {
                    let _ = transaction.rollback().await;
                    Ok(None)
                }
            }
        }
    }

    /// Serializes ownership transfers against Membership departures across Hosts.
    pub async fn lock_space_transfer(
        &self,
        space_id: Id,
    ) -> Result<HostSpaceTransferLock, HostError> {
        match &self.pool {
            StorePool::Sqlite(_) => {
                let _ = space_id;
                Ok(HostSpaceTransferLock::Local)
            }
            #[cfg(feature = "postgres")]
            StorePool::Postgres {
                directory_lock_pool,
                ..
            } => {
                let mut transaction = directory_lock_pool.begin().await?;
                let space_str = space_id.to_string();
                DbExec::Postgres {
                    conn: &mut transaction,
                    space_id: None,
                }
                .lock(LockKey::HostSpaceTransfer(&space_str))
                .await?;
                Ok(HostSpaceTransferLock::Postgres { transaction })
            }
        }
    }

    /// Upgrades a held transfer lock into a directory lock on the same
    /// database transaction without acquiring a second pool connection.
    pub async fn upgrade_transfer_to_directory_lock(
        &self,
        lock: HostSpaceTransferLock,
        space_id: Id,
    ) -> Result<HostSpaceDirectoryLock, HostError> {
        match (&self.pool, lock) {
            (StorePool::Sqlite(_), HostSpaceTransferLock::Local) => {
                let _ = space_id;
                Ok(HostSpaceDirectoryLock::Local)
            }
            #[cfg(feature = "postgres")]
            (StorePool::Postgres { .. }, HostSpaceTransferLock::Postgres { mut transaction }) => {
                let space_str = space_id.to_string();
                DbExec::Postgres {
                    conn: &mut transaction,
                    space_id: None,
                }
                .lock(LockKey::HostSpaceDirectory(&space_str))
                .await?;
                Ok(HostSpaceDirectoryLock::Postgres { transaction })
            }
            #[cfg(feature = "postgres")]
            _ => Err(HostError::Invalid(
                "the PostgreSQL transfer lock is unavailable".to_owned(),
            )),
        }
    }

    /// Serializes one Space's Record read and directory write across Hosts.
    pub async fn lock_space_directory(
        &self,
        space_id: Id,
    ) -> Result<HostSpaceDirectoryLock, HostError> {
        match &self.pool {
            StorePool::Sqlite(_) => {
                let _ = space_id;
                Ok(HostSpaceDirectoryLock::Local)
            }
            #[cfg(feature = "postgres")]
            StorePool::Postgres {
                directory_lock_pool,
                ..
            } => {
                // The business and control pools may both be at their two-connection
                // minimum. Keep ordering leases on a dedicated pool so cold provisioning
                // can still use the control pool for its temporary node registration.
                let mut transaction = directory_lock_pool.begin().await?;
                let space_str = space_id.to_string();
                DbExec::Postgres {
                    conn: &mut transaction,
                    space_id: None,
                }
                .lock(LockKey::HostSpaceDirectory(&space_str))
                .await?;
                Ok(HostSpaceDirectoryLock::Postgres { transaction })
            }
        }
    }

    /// Acquires a cross-Host lifecycle-change advisory lock on the dedicated
    /// directory lock pool.
    ///
    /// The transaction holds the lock until the caller's change ends. Keeping
    /// it off the business pool keeps a nested directory read from starving
    /// the business connections of a two-connection deployment.
    #[cfg(feature = "postgres")]
    pub(crate) async fn lock_lifecycle_change(
        &self,
        namespace: i32,
        key: &str,
    ) -> Result<sqlx::Transaction<'static, sqlx::Postgres>, HostError> {
        match &self.pool {
            StorePool::Sqlite(_) => Err(HostError::Invalid(
                "lifecycle change locks need PostgreSQL".to_owned(),
            )),
            StorePool::Postgres {
                directory_lock_pool,
                ..
            } => {
                let mut transaction = directory_lock_pool.begin().await?;
                sqlx::query("SELECT pg_advisory_xact_lock($1, hashtext($2))")
                    .bind(namespace)
                    .bind(key)
                    .execute(&mut *transaction)
                    .await?;
                Ok(transaction)
            }
        }
    }
}

/// Validates that a landing target is either absent or a named container pair.
fn normalize_invitation_landing(
    landing_kind: Option<&str>,
    landing_id: Option<Id>,
) -> Result<(Option<&str>, Option<Id>), HostError> {
    match (landing_kind, landing_id) {
        (None, None) => Ok((None, None)),
        (Some(kind @ ("board" | "group")), Some(id)) => Ok((Some(kind), Some(id))),
        _ => Err(HostError::Invitation(
            "the invitation landing target is invalid",
        )),
    }
}

/// Reads a Membership inside the caller's transaction. The Owner fallback
/// keeps Spaces made before the Membership table usable without inventing
/// Member rows for them.
pub(crate) async fn space_membership_in(
    exec: &mut DbExec<'_>,
    space_id: Id,
    account_id: Id,
) -> Result<Option<String>, HostError> {
    let mut q = exec.sql();
    q.push(
        "SELECT role FROM (\
             SELECT role, 0 AS membership_order FROM space_members \
              WHERE space_id = ",
    )
    .bind(space_id)
    .push(" AND account_id = ")
    .bind(account_id)
    .push(
        " AND left_at IS NULL \
             UNION ALL \
             SELECT 'owner', 1 FROM host_spaces WHERE id = ",
    )
    .bind(space_id)
    .push(" AND owner_account_id = ")
    .bind(account_id)
    .push(") AS memberships ORDER BY membership_order LIMIT 1");
    exec.fetch_opt_str(q).await.map_err(Into::into)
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

async fn set_space_member_subjects_in(
    exec: &mut DbExec<'_>,
    space_id: Id,
    subjects: &[(Id, String)],
) -> Result<usize, HostError> {
    #[cfg(feature = "postgres")]
    if let DbExec::Postgres { conn, .. } = exec {
        let account_ids: Vec<String> = subjects.iter().map(|(id, _)| id.to_string()).collect();
        let subject_values: Vec<String> = subjects.iter().map(|(_, sub)| sub.clone()).collect();
        let res = sqlx::query(
            "UPDATE space_members m \
             SET subject = v.subject \
             FROM UNNEST($2::text[], $3::text[]) AS v(account_id, subject) \
             WHERE m.space_id = $1 AND m.account_id = v.account_id AND m.subject IS NULL",
        )
        .bind(space_id.to_string())
        .bind(account_ids)
        .bind(subject_values)
        .execute(&mut **conn)
        .await?;
        return Ok(usize::try_from(res.rows_affected()).unwrap_or(0));
    }
    let mut updated = 0usize;
    for (account_id, subject) in subjects {
        let mut q = exec.sql();
        q.push("UPDATE space_members SET subject = ")
            .bind(subject.as_str())
            .push(" WHERE space_id = ")
            .bind(space_id)
            .push(" AND account_id = ")
            .bind(*account_id)
            .push(" AND subject IS NULL");
        let rows = exec.execute(q).await?;
        updated += usize::try_from(rows).unwrap_or(0);
    }
    Ok(updated)
}

#[cfg(any(test, feature = "test-support"))]
impl HostStore {
    /// Writes a recipient identifier onto an existing link invitation so the
    /// contract tests can prove the received inbox ignores bearer-token rows.
    pub async fn set_space_invitation_recipient_for_test(
        &self,
        invitation_id: Id,
        recipient: &str,
    ) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.push("UPDATE space_invitations SET recipient_identifier = ")
            .bind(recipient)
            .push(" WHERE id = ")
            .bind(invitation_id);
        exec.execute(q).await?;
        tx.commit().await?;
        Ok(())
    }

    /// Sets a link invitation's expiry so tests can expire a consumed link
    /// without waiting for real time.
    pub async fn set_space_invitation_expiry_for_test(
        &self,
        invitation_id: Id,
        expires_at: i64,
    ) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.push("UPDATE space_invitations SET expires_at = ")
            .bind(expires_at)
            .push(" WHERE id = ")
            .bind(invitation_id);
        exec.execute(q).await?;
        tx.commit().await?;
        Ok(())
    }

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
