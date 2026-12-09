//! Delegated identities and the sessions they sign in.

use crate::postgres::{space_query, space_query_scalar};

use crate::identity::Account;

use std::collections::HashMap;

use neha::id::Id;
use neha::role::Role;
use neha::time::Timestamp;
use sqlx::Row;

use super::account::validate_display_name;
use super::{IdentityError, PostgresIdentity, finish_transaction};

/// Advisory-lock namespace for the one-Owner-per-Space rule.
const FIRST_OWNER_LOCK: i32 = 734_220_105;

impl PostgresIdentity {
    /// Returns the local Membership one delegated Account subject belongs to.
    pub async fn delegated_account(
        &self,
        issuer: &str,
        subject: &str,
    ) -> Result<Option<Account>, IdentityError> {
        let row = space_query(
            self.space_id,
            "SELECT a.id, a.display_name, a.is_admin, a.role \
             FROM account_identities i JOIN accounts a ON a.id = i.account_id \
             WHERE i.issuer = ? AND i.subject = ?",
        )
        .bind(issuer)
        .bind(subject)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(super::account_from_row).transpose()
    }

    /// Returns every delegated subject and its local Membership for one issuer.
    pub async fn delegated_accounts(
        &self,
        issuer: &str,
    ) -> Result<HashMap<String, Id>, IdentityError> {
        let rows = space_query(
            self.space_id,
            "SELECT subject, account_id FROM account_identities WHERE issuer = ?",
        )
        .bind(issuer)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|row| {
                let subject: String = row.try_get("subject")?;
                let account: String = row.try_get("account_id")?;
                Ok((
                    subject,
                    account.parse().map_err(|_| IdentityError::Corrupt)?,
                ))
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
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            if role == Role::Owner {
                // The insert below is SELECT ... WHERE NOT EXISTS under READ
                // COMMITTED: two transactions can both see no Account and
                // insert. Serialize per Space so the loser observes the
                // winner's committed row and reports AlreadyInitialized. A
                // repeated call for the same subject finds the winner's
                // identity and returns it instead.
                sqlx::query("SELECT pg_advisory_xact_lock($1, hashtext($2))")
                    .bind(FIRST_OWNER_LOCK)
                    .bind(self.space_id.to_string())
                    .execute(&mut *transaction)
                    .await?;
            }
            if let Some(row) = space_query(self.space_id,
                "SELECT a.id, a.display_name, a.is_admin, a.role \
                 FROM account_identities i JOIN accounts a ON a.id = i.account_id \
                 WHERE i.issuer = ? AND i.subject = ?",
            )
            .bind(issuer)
            .bind(subject)
            .fetch_optional(&mut *transaction)
            .await?
            {
                return super::account_from_row(&row);
            }
            let id = Id::new();
            let created_at = Timestamp::now().as_microseconds();
            let inserted = if role == Role::Owner {
                space_query(self.space_id,
                    "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at, role) \
                     SELECT ?, ?, '', ?, ?, ? WHERE NOT EXISTS (SELECT 1 FROM accounts)",
                )
            } else {
                space_query(self.space_id,
                    "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at, role) \
                     VALUES (?, ?, '', ?, ?, ?)",
                )
            }
            .bind(id.to_string())
            .bind(&display_name)
            .bind(i64::from(role.administers()))
            .bind(created_at)
            .bind(role.as_str())
            .execute(&mut *transaction)
            .await
            .map_err(|error| match error {
                sqlx::Error::Database(error) if error.is_unique_violation() => {
                    IdentityError::NameTaken
                }
                error => error.into(),
            })?;
            if inserted.rows_affected() != 1 {
                return Err(IdentityError::AlreadyInitialized);
            }
            space_query(self.space_id,
                "INSERT INTO account_identities (account_id, issuer, subject, created_at) \
                 VALUES (?, ?, ?, ?)",
            )
            .bind(id.to_string())
            .bind(issuer)
            .bind(subject)
            .bind(created_at)
            .execute(&mut *transaction)
            .await?;

            Ok(Account {
                id,
                display_name,
                is_admin: role.administers(),
                role,
            })
        }
        .await;
        finish_transaction(transaction, result).await
    }

    /// Returns the account identifiers that hold a delegated identity.
    pub async fn delegated_account_ids(&self) -> Result<Vec<Id>, IdentityError> {
        let rows = space_query_scalar::<String>(
            self.space_id,
            "SELECT account_id FROM account_identities",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|id| id.parse().map_err(|_| IdentityError::Corrupt))
            .collect()
    }

    /// Drops an unrecorded delegated Membership without touching Space Sessions.
    pub async fn forget_delegated_account(&self, account: Id) -> Result<(), IdentityError> {
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            space_query(
                self.space_id,
                "DELETE FROM account_identities WHERE account_id = ?",
            )
            .bind(account.to_string())
            .execute(&mut *transaction)
            .await?;
            space_query(self.space_id, "DELETE FROM accounts WHERE id = ?")
                .bind(account.to_string())
                .execute(&mut *transaction)
                .await?;
            Ok(())
        }
        .await;
        finish_transaction(transaction, result).await
    }

    /// Returns the delegated subject bound to one local Membership.
    pub async fn delegated_subject(&self, account: Id) -> Result<Option<String>, IdentityError> {
        let subject = space_query_scalar::<String>(
            self.space_id,
            "SELECT subject FROM account_identities WHERE account_id = ?",
        )
        .bind(account.to_string())
        .fetch_optional(&self.pool)
        .await?;

        Ok(subject)
    }
}
