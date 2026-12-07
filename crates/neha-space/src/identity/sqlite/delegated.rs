//! Delegated identities and their Space-local Membership projections.

use std::collections::HashMap;

use neha::id::Id;
use neha::role::Role;
use neha::time::Timestamp;
use sqlx::Row;

use super::account::validate_display_name;
use super::{Account, IdentityError, SqliteIdentity, begin_immediate, finish_immediate};

impl SqliteIdentity {
    /// Returns the local Membership one delegated Account subject belongs to.
    pub async fn delegated_account(
        &self,
        issuer: &str,
        subject: &str,
    ) -> Result<Option<Account>, IdentityError> {
        let row = sqlx::query(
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
        let rows =
            sqlx::query("SELECT subject, account_id FROM account_identities WHERE issuer = ?")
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
        if role == Role::Owner {
            let accounts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
                .fetch_one(&self.pool)
                .await?;
            if accounts > 0 {
                return Err(IdentityError::AlreadyInitialized);
            }
        }
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            if let Some(row) = sqlx::query(
                "SELECT a.id, a.display_name, a.is_admin, a.role \
                 FROM account_identities i JOIN accounts a ON a.id = i.account_id \
                 WHERE i.issuer = ? AND i.subject = ?",
            )
            .bind(issuer)
            .bind(subject)
            .fetch_optional(&mut *connection)
            .await?
            {
                return super::account_from_row(&row);
            }
            let id = Id::new();
            let created_at = Timestamp::now().as_microseconds();
            sqlx::query(
                "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at, role) \
                 VALUES (?, ?, '', ?, ?, ?)",
            )
            .bind(id.to_string())
            .bind(&display_name)
            .bind(role.administers())
            .bind(created_at)
            .bind(role.as_str())
            .execute(&mut *connection)
            .await
            .map_err(|error| match error {
                sqlx::Error::Database(error) if error.is_unique_violation() => {
                    IdentityError::NameTaken
                }
                error => error.into(),
            })?;
            sqlx::query(
                "INSERT INTO account_identities (account_id, issuer, subject, created_at) \
                 VALUES (?, ?, ?, ?)",
            )
            .bind(id.to_string())
            .bind(issuer)
            .bind(subject)
            .bind(created_at)
            .execute(&mut *connection)
            .await?;

            Ok(Account {
                id,
                display_name,
                is_admin: role.administers(),
                role,
            })
        }
        .await;
        finish_immediate(&mut connection, result).await
    }

    /// Returns the account identifiers that hold a delegated identity.
    pub async fn delegated_account_ids(&self) -> Result<Vec<Id>, IdentityError> {
        let rows = sqlx::query_scalar::<_, String>("SELECT account_id FROM account_identities")
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|id| id.parse().map_err(|_| IdentityError::Corrupt))
            .collect()
    }

    /// Drops an unrecorded delegated Membership without touching Space Sessions.
    pub async fn forget_delegated_account(&self, account: Id) -> Result<(), IdentityError> {
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            sqlx::query("DELETE FROM authenticators WHERE account_id = ?")
                .bind(account.to_string())
                .execute(&mut *connection)
                .await?;
            sqlx::query("DELETE FROM passkeys WHERE account_id = ?")
                .bind(account.to_string())
                .execute(&mut *connection)
                .await?;
            sqlx::query("DELETE FROM account_identities WHERE account_id = ?")
                .bind(account.to_string())
                .execute(&mut *connection)
                .await?;
            sqlx::query("DELETE FROM accounts WHERE id = ?")
                .bind(account.to_string())
                .execute(&mut *connection)
                .await?;
            Ok(())
        }
        .await;
        finish_immediate(&mut connection, result).await
    }

    /// Returns the delegated subject bound to one local Membership.
    pub async fn delegated_subject(&self, account: Id) -> Result<Option<String>, IdentityError> {
        let subject = sqlx::query_scalar::<_, String>(
            "SELECT subject FROM account_identities WHERE account_id = ?",
        )
        .bind(account.to_string())
        .fetch_optional(&self.pool)
        .await?;

        Ok(subject)
    }
}
