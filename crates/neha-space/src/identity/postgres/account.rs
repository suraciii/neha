//! PostgreSQL Space-local Account projections and roles.

use crate::postgres::{space_query, space_query_scalar};

use neha::id::Id;
use neha::role::Role;
use sqlx::Row;

use super::{IdentityError, PostgresIdentity};

pub use crate::identity::sqlite::account::Account;
pub(crate) use crate::identity::sqlite::account::validate_display_name;

impl PostgresIdentity {
    /// Returns the Space Owner, once its Membership exists.
    pub async fn owner_account(&self) -> Result<Option<Account>, IdentityError> {
        let row = space_query(
            self.space_id,
            "SELECT id, display_name, is_admin, role FROM accounts \
             WHERE role = 'owner' LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(account_from_row).transpose()
    }

    /// Returns every Space-local Account identifier.
    pub async fn account_ids(&self) -> Result<Vec<Id>, IdentityError> {
        let rows = space_query_scalar::<String>(self.space_id, "SELECT id FROM accounts")
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|id| id.parse().map_err(|_| IdentityError::Corrupt))
            .collect()
    }

    /// Returns every Space-local Account's stored role.
    pub async fn account_roles(
        &self,
    ) -> Result<std::collections::HashMap<Id, Role>, IdentityError> {
        let rows = space_query(self.space_id, "SELECT id, role FROM accounts")
            .fetch_all(&self.pool)
            .await?;
        let mut roles = std::collections::HashMap::with_capacity(rows.len());
        for row in rows {
            let id: String = row.try_get("id")?;
            let role: String = row.try_get("role")?;
            let id: Id = id.parse().map_err(|_| IdentityError::Corrupt)?;
            let role: Role = role.parse().map_err(|_| IdentityError::Corrupt)?;
            roles.insert(id, role);
        }
        Ok(roles)
    }

    /// Sets a Membership's role and keeps its legacy Admin flag in step.
    pub async fn set_role(&self, account: Id, role: Role) -> Result<bool, IdentityError> {
        let query = space_query(
            self.space_id,
            "UPDATE accounts SET role = ?, is_admin = ? \
             WHERE id = ? AND (role <> ? OR is_admin <> ?)",
        )
        .bind(role.as_str())
        .bind(i64::from(role.administers()))
        .bind(account.to_string())
        .bind(role.as_str())
        .bind(i64::from(role.administers()));
        let updated = self.execute_write(query).await?;
        Ok(updated.rows_affected() > 0)
    }

    /// Brings stored Membership roles in step with the Record.
    pub async fn sync_roles(&self, roles: &[(Id, Role)]) -> Result<usize, IdentityError> {
        let mut changed = 0;
        for (account, role) in roles {
            if self.set_role(*account, *role).await? {
                changed += 1;
            }
        }
        Ok(changed)
    }
}

pub(super) fn account_from_row(row: &sqlx::postgres::PgRow) -> Result<Account, IdentityError> {
    let id: String = row.try_get("id")?;
    let role: String = row.try_get("role")?;
    let role: Role = role.parse().map_err(|_| IdentityError::Corrupt)?;
    Ok(Account {
        id: id.parse().map_err(|_| IdentityError::Corrupt)?,
        display_name: row.try_get("display_name")?,
        is_admin: role.administers(),
        role,
    })
}
