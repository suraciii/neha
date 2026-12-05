//! Invitation claims for accounts that are about to join.

use crate::postgres::space_query;

use neha::id::Id;
use sqlx::Row;

use super::{IdentityError, PostgresIdentity, digest, now};

impl PostgresIdentity {
    /// Claims an invitation for one account that is about to be created.
    ///
    /// The claim is one conditional update, so two joins that present the same
    /// secret cannot both take it.
    pub async fn reserve_invitation(
        &self,
        secret: &str,
        account: Id,
    ) -> Result<bool, IdentityError> {
        let secret_hash = digest(secret);
        let claimed = self
            .execute_write(
                space_query(
                    self.space_id,
                    "UPDATE invitations SET claimed_by = ? \
                     WHERE secret_hash = ? AND claimed_by IS NULL AND expires_at > ?",
                )
                .bind(account.to_string())
                .bind(secret_hash.as_slice())
                .bind(now()),
            )
            .await?;

        Ok(claimed.rows_affected() > 0)
    }

    /// Finishes the invitation a join claimed: it admits no one else.
    pub async fn finalize_invitation(&self, account: Id) -> Result<(), IdentityError> {
        self.execute_write(
            space_query(
                self.space_id,
                "DELETE FROM invitations WHERE claimed_by = ?",
            )
            .bind(account.to_string()),
        )
        .await?;

        Ok(())
    }

    /// Releases the invitation a join claimed, so it admits one User again.
    pub async fn release_invitation(&self, account: Id) -> Result<(), IdentityError> {
        self.execute_write(
            space_query(
                self.space_id,
                "UPDATE invitations SET claimed_by = NULL WHERE claimed_by = ?",
            )
            .bind(account.to_string()),
        )
        .await?;

        Ok(())
    }

    /// Returns the accounts whose join claimed an invitation and has not
    /// finished.
    pub async fn invitation_claims(&self) -> Result<Vec<Id>, IdentityError> {
        let rows = space_query(
            self.space_id,
            "SELECT claimed_by FROM invitations WHERE claimed_by IS NOT NULL",
        )
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|row| -> Result<Id, IdentityError> {
                let account: String = row.try_get("claimed_by")?;
                account.parse().map_err(|_| IdentityError::Corrupt)
            })
            .collect()
    }
}
