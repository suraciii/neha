//! Delegated identities and their Space-local Membership projections.

use std::collections::HashMap;

use neha::id::Id;
use neha::identity::{Account, IdentityError};
use neha::role::Role;
use neha::time::Timestamp;

use crate::db::{LockKey, is_unique_violation};

use super::Identity;
use super::account::{account_from_row, validate_display_name};

impl Identity {
    /// Returns the local Membership one delegated Account subject belongs to.
    pub async fn delegated_account(
        &self,
        issuer: &str,
        subject: &str,
    ) -> Result<Option<Account>, IdentityError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT a.id, a.display_name, a.is_admin, a.role \
             FROM account_identities i JOIN accounts a ON a.id = i.account_id \
             WHERE ",
        )
        .where_space_of("i")
        .where_space_of("a")
        .push("i.issuer = ")
        .bind(issuer)
        .push(" AND i.subject = ")
        .bind(subject);
        let row = exec
            .fetch_optional(q)
            .await
            .map_err(crate::identity::database)?;
        row.as_ref().map(account_from_row).transpose()
    }

    /// Returns every delegated subject and its local Membership for one issuer.
    pub async fn delegated_accounts(
        &self,
        issuer: &str,
    ) -> Result<HashMap<String, Id>, IdentityError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT subject, account_id FROM account_identities WHERE ")
            .where_space()
            .push("issuer = ")
            .bind(issuer);
        let rows = exec.fetch_all(q).await.map_err(crate::identity::database)?;
        rows.into_iter()
            .map(|row| {
                let subject = row.get_str("subject").map_err(crate::identity::database)?;
                let account = row
                    .get_str("account_id")
                    .map_err(crate::identity::database)?
                    .parse()
                    .map_err(|_| IdentityError::Corrupt)?;
                Ok((subject, account))
            })
            .collect()
    }

    /// Creates the local Membership a delegated Account subject first joins.
    ///
    /// A repeated call answers the Membership already bound to the subject, so
    /// a handoff retried after a crash makes no second Member.
    pub async fn create_delegated_account(
        &self,
        issuer: &str,
        subject: &str,
        display_name: &str,
        role: Role,
    ) -> Result<Account, IdentityError> {
        let display_name = validate_display_name(display_name)?;
        let mut tx = self.begin_write().await?;
        let account = {
            let mut exec = tx.exec();
            if role == Role::Owner
                && let Some(space_id) = self.space_id_string()
            {
                // Under PostgreSQL READ COMMITTED, serialize first-Owner creation
                // per Space so a concurrent caller sees the winner's committed row.
                exec.lock(LockKey::SpaceOwnerCreate(&space_id))
                    .await
                    .map_err(crate::identity::database)?;
            }

            let mut existing = exec.sql();
            existing
                .push(
                    "SELECT a.id, a.display_name, a.is_admin, a.role \
                     FROM account_identities i JOIN accounts a ON a.id = i.account_id \
                     WHERE ",
                )
                .where_space_of("i")
                .where_space_of("a")
                .push("i.issuer = ")
                .bind(issuer)
                .push(" AND i.subject = ")
                .bind(subject);
            if let Some(row) = exec
                .fetch_optional(existing)
                .await
                .map_err(crate::identity::database)?
            {
                let account = account_from_row(&row)?;
                tx.commit().await.map_err(crate::identity::database)?;
                return Ok(account);
            }

            let id = Id::new();
            let created_at = Timestamp::now().as_microseconds();
            let inserted = if role == Role::Owner {
                let mut q = exec.sql();
                q.push("INSERT INTO accounts (")
                    .push_space_col()
                    .push("id, display_name, password_hash, is_admin, created_at, role) SELECT ")
                    .bind_space_col()
                    .bind(id)
                    .push(", ")
                    .bind(display_name.as_str())
                    .push(", '', ")
                    .bind_flag(role.administers())
                    .push(", ")
                    .bind(created_at)
                    .push(", ")
                    .bind(role.as_str())
                    .push(" WHERE NOT EXISTS (SELECT 1 FROM accounts")
                    .where_space_only()
                    .push(")");
                exec.execute(q).await
            } else {
                let mut q = exec.sql();
                q.insert("accounts")
                    .col("id", id)
                    .col("display_name", display_name.as_str())
                    .col("password_hash", "")
                    .col_flag("is_admin", role.administers())
                    .col("created_at", created_at)
                    .col("role", role.as_str())
                    .finish();
                exec.execute(q).await
            }
            .map_err(|error| {
                if is_unique_violation(&error) {
                    IdentityError::NameTaken
                } else {
                    crate::identity::database(error)
                }
            })?;
            if inserted != 1 {
                return Err(IdentityError::AlreadyInitialized);
            }

            let mut link = exec.sql();
            link.insert("account_identities")
                .col("account_id", id)
                .col("issuer", issuer)
                .col("subject", subject)
                .col("created_at", created_at)
                .finish();
            exec.execute(link)
                .await
                .map_err(crate::identity::database)?;

            Account {
                id,
                display_name,
                is_admin: role.administers(),
                role,
            }
        };
        tx.commit().await.map_err(crate::identity::database)?;
        Ok(account)
    }

    /// Drops an unrecorded delegated Membership without touching Space Sessions.
    pub async fn forget_delegated_account(&self, account: Id) -> Result<(), IdentityError> {
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut del_identity = exec.sql();
            del_identity
                .push("DELETE FROM account_identities WHERE ")
                .where_space()
                .push("account_id = ")
                .bind(account);
            exec.execute(del_identity)
                .await
                .map_err(crate::identity::database)?;

            let mut del_account = exec.sql();
            del_account
                .push("DELETE FROM accounts WHERE ")
                .where_space()
                .push("id = ")
                .bind(account);
            exec.execute(del_account)
                .await
                .map_err(crate::identity::database)?;
        }
        tx.commit().await.map_err(crate::identity::database)?;
        Ok(())
    }

    /// Returns the delegated subject bound to one local Membership.
    pub async fn delegated_subject(&self, account: Id) -> Result<Option<String>, IdentityError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT subject FROM account_identities WHERE ")
            .where_space()
            .push("account_id = ")
            .bind(account);
        exec.fetch_opt_str(q)
            .await
            .map_err(crate::identity::database)
    }
}

impl neha_record::billing::SubjectResolver for Identity {
    fn subject_for_user(
        &self,
        user_id: Id,
    ) -> neha_record::billing::BoxFuture<'_, Result<Option<String>, String>> {
        Box::pin(async move {
            self.delegated_subject(user_id)
                .await
                .map_err(|error| error.to_string())
        })
    }
}
