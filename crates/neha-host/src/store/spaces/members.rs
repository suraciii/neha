//! Space Membership, roles, departures, and directory synchronization on
//! [`HostStore`].

use std::collections::HashMap;

use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
#[cfg(feature = "postgres")]
use neha_sql::db::DbTx;
use neha_sql::db::{DbExec, LockKey, batch_chunks};

use super::push_select_spaces;
use crate::store::rows::{space_from_row, space_member_from_row};
use crate::store::{
    DepartLockedOutcome, HostError, HostSpaceDirectoryLock, HostSpaceMember, HostStore, SpaceLeave,
    StorePool,
};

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

impl HostStore {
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

    /// Indexed O(1) Member Account lookup by `(space_id, subject)`, including
    /// departed Members so deferred billing debits still settle to the right Account.
    pub async fn account_by_space_subject_any(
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
            .push(" LIMIT 1");
        let row = exec.fetch_opt_str(q).await?;
        row.map(|id| {
            id.parse()
                .map_err(|_| HostError::Invalid("bad account id".to_owned()))
        })
        .transpose()
    }

    /// Lists active, non-deleted Space ids where `account_id` currently holds a
    /// Membership (or owns the Space), so Account credit changes can wake that
    /// Account's running Hosted Computers across Spaces.
    pub async fn active_space_ids_for_account(&self, account_id: Id) -> Result<Vec<Id>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT DISTINCT s.id \
             FROM host_spaces s \
             LEFT JOIN space_members m \
               ON m.space_id = s.id AND m.account_id = ",
        )
        .bind(account_id)
        .push(" AND m.left_at IS NULL WHERE s.status = 'active' AND s.deleted_at IS NULL AND (s.owner_account_id = ")
        .bind(account_id)
        .push(" OR m.account_id IS NOT NULL)");
        let rows = exec.fetch_all(q).await?;
        rows.into_iter()
            .map(|row| row.get_id("id").map_err(HostError::from))
            .collect()
    }

    /// Counts active, non-deleted Spaces owned by or joined by each Account.
    pub async fn active_space_counts_by_account(&self) -> Result<HashMap<Id, u32>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT account_id, COUNT(DISTINCT space_id) AS cnt FROM ( \
                 SELECT owner_account_id AS account_id, id AS space_id \
                 FROM host_spaces WHERE deleted_at IS NULL AND status = 'active' \
                 UNION \
                 SELECT m.account_id, m.space_id \
                 FROM space_members m \
                 JOIN host_spaces s ON s.id = m.space_id \
                 WHERE m.left_at IS NULL AND s.deleted_at IS NULL AND s.status = 'active' \
             ) memberships GROUP BY account_id",
        );
        let rows = exec.fetch_all(q).await?;
        let mut counts = HashMap::with_capacity(rows.len());
        for row in rows {
            let account_id = row.get_id("account_id")?;
            let count = u32::try_from(row.get_i64("cnt")?.max(0)).unwrap_or(u32::MAX);
            counts.insert(account_id, count);
        }
        Ok(counts)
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
        super::super::push_relay::delete_push_relay_channels_for_space_account(
            exec, space_id, account_id,
        )
        .await?;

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
}
