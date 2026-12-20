//! Space-local Account projections, roles, and shared credential helpers.

use std::collections::HashMap;

use neha::id::Id;
use neha::role::Role;

pub use neha_space_api::identity::Account;

use neha_sql::db::DbRow;

use super::{Identity, IdentityError, MAX_DISPLAY_NAME_CHARS};

impl Identity {
    /// Returns the Space Owner, once its Membership exists.
    pub async fn owner_account(&self) -> Result<Option<Account>, IdentityError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT id, display_name, is_admin, role FROM accounts WHERE ")
            .where_space()
            .push("role = 'owner' LIMIT 1");
        let row = exec
            .fetch_optional(q)
            .await
            .map_err(crate::identity::database)?;
        row.as_ref().map(account_from_row).transpose()
    }

    /// Returns one Space-local Account by identifier, when its Membership exists.
    pub async fn account_by_id(&self, account: Id) -> Result<Option<Account>, IdentityError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT id, display_name, is_admin, role FROM accounts WHERE ")
            .where_space()
            .push("id = ")
            .bind(account)
            .push(" LIMIT 1");
        let row = exec
            .fetch_optional(q)
            .await
            .map_err(crate::identity::database)?;
        row.as_ref().map(account_from_row).transpose()
    }

    /// Returns every Space-local Account identifier.
    pub async fn account_ids(&self) -> Result<Vec<Id>, IdentityError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT id FROM accounts").where_space_only();
        let rows = exec.fetch_all(q).await.map_err(crate::identity::database)?;
        rows.iter()
            .map(|row| {
                row.get_str("id")
                    .map_err(crate::identity::database)?
                    .parse()
                    .map_err(|_| IdentityError::Corrupt)
            })
            .collect()
    }

    /// Returns every Space-local Account's stored role.
    pub async fn account_roles(&self) -> Result<HashMap<Id, Role>, IdentityError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT id, role FROM accounts").where_space_only();
        let rows = exec.fetch_all(q).await.map_err(crate::identity::database)?;
        let mut roles = HashMap::with_capacity(rows.len());
        for row in rows {
            let id: Id = row
                .get_str("id")
                .map_err(crate::identity::database)?
                .parse()
                .map_err(|_| IdentityError::Corrupt)?;
            let role: Role = row
                .get_str("role")
                .map_err(crate::identity::database)?
                .parse()
                .map_err(|_| IdentityError::Corrupt)?;
            roles.insert(id, role);
        }
        Ok(roles)
    }

    /// Sets a Membership's role and keeps its legacy Admin flag in step.
    pub async fn set_role(&self, account: Id, role: Role) -> Result<bool, IdentityError> {
        let mut tx = self.begin_write().await?;
        let updated = {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE accounts SET role = ")
                .bind(role.as_str())
                .push(", is_admin = ")
                .bind_flag(role.administers())
                .push(" WHERE ")
                .where_space()
                .push("id = ")
                .bind(account)
                .push(" AND (role <> ")
                .bind(role.as_str())
                .push(" OR is_admin <> ")
                .bind_flag(role.administers())
                .push(")");
            exec.execute(q).await.map_err(crate::identity::database)?
        };
        tx.commit().await.map_err(crate::identity::database)?;
        Ok(updated > 0)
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

pub(super) fn account_from_row(row: &DbRow) -> Result<Account, IdentityError> {
    let id = row.get_str("id").map_err(crate::identity::database)?;
    let role = row.get_str("role").map_err(crate::identity::database)?;
    let role: Role = role.parse().map_err(|_| IdentityError::Corrupt)?;
    Ok(Account {
        id: id.parse().map_err(|_| IdentityError::Corrupt)?,
        display_name: row
            .get_str("display_name")
            .map_err(crate::identity::database)?,
        is_admin: role.administers(),
        role,
    })
}

pub(crate) fn validate_display_name(display_name: &str) -> Result<String, IdentityError> {
    let trimmed = display_name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_DISPLAY_NAME_CHARS {
        return Err(IdentityError::InvalidName);
    }
    Ok(trimmed.to_owned())
}
