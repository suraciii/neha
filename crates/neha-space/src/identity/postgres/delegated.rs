//! Delegated identities and the sessions they sign in.

use crate::postgres::{space_query, space_query_scalar};

use std::collections::HashMap;

use neha::id::Id;
use neha::role::Role;
use neha::time::Timestamp;
use sqlx::Row;

use super::account::validate_display_name;
use super::{
    Account, IdentityError, PostgresIdentity, SessionClient, digest, finish_transaction, now,
};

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
        if role == Role::Owner {
            let accounts: i64 = space_query_scalar(self.space_id, "SELECT COUNT(*) FROM accounts")
                .fetch_one(&self.pool)
                .await?;
            if accounts > 0 {
                return Err(IdentityError::AlreadyInitialized);
            }
        }
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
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
            space_query(self.space_id,
                "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at, role) \
                 VALUES (?, ?, '', ?, ?, ?)",
            )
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

    /// Stores the local session a host handoff or a resolved token signs in.
    ///
    /// The session's identifier is the host session's, so the Space checks one
    /// identifier against both tables. The token itself is stored only as its
    /// digest.
    pub async fn ensure_delegated_session(
        &self,
        account: Id,
        session: Id,
        token: &str,
        client: SessionClient,
    ) -> Result<(), IdentityError> {
        let token_hash = digest(token);
        let now = now();
        self.execute_write(
            space_query(
                self.space_id,
                "INSERT INTO sessions \
                 (id, token_hash, account_id, kind, name, created_at, last_seen) \
                 VALUES (?, ?, ?, ?, ?, ?, ?) \
                 ON CONFLICT(space_id, id) DO UPDATE SET \
                     token_hash = excluded.token_hash, \
                     account_id = excluded.account_id, \
                     kind = excluded.kind, \
                     name = excluded.name, \
                     last_seen = excluded.last_seen",
            )
            .bind(session.to_string())
            .bind(token_hash.as_slice())
            .bind(account.to_string())
            .bind(&client.kind)
            .bind(&client.name)
            .bind(now)
            .bind(now),
        )
        .await?;

        Ok(())
    }

    /// Ends one local session by identifier, without checking its account.
    ///
    /// A delegated Space calls this after the hosting layer says the host
    /// session is gone; the row is only a projection of that authority.
    pub async fn forget_session(&self, session: Id) -> Result<(), IdentityError> {
        self.execute_write(
            space_query(self.space_id, "DELETE FROM sessions WHERE id = ?")
                .bind(session.to_string()),
        )
        .await?;

        Ok(())
    }

    /// Ends every local session of one Account without requiring a live
    /// caller. The hosting layer uses this after it has authoritatively
    /// removed the Account from one Space.
    pub async fn end_sessions_for_account(&self, account: Id) -> Result<Vec<Id>, IdentityError> {
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            let rows = space_query_scalar::<String>(
                self.space_id,
                "SELECT id FROM sessions WHERE account_id = ?",
            )
            .bind(account.to_string())
            .fetch_all(&mut *transaction)
            .await?;
            let mut sessions = Vec::with_capacity(rows.len());
            for id in rows {
                sessions.push(id.parse().map_err(|_| IdentityError::Corrupt)?);
            }
            space_query(self.space_id, "DELETE FROM sessions WHERE account_id = ?")
                .bind(account.to_string())
                .execute(&mut *transaction)
                .await?;
            Ok(sessions)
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
