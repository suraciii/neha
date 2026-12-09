//! Space-local Account projections, roles, and shared credential helpers.

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash};
use neha::id::Id;
use neha::role::Role;
use serde::{Deserialize, Serialize};
use sqlx::Row;
use ts_rs::TS;

use super::{IdentityError, SqliteIdentity};

/// The shortest password the Control Plane accepts.
pub const MIN_PASSWORD_BYTES: usize = 8;

/// The longest display name a Membership accepts.
pub const MAX_DISPLAY_NAME_CHARS: usize = 64;

/// How many passkeys one Account may hold.
pub const MAX_PASSKEYS: usize = 10;

/// The longest passkey name, in Unicode scalar values.
pub const MAX_PASSKEY_NAME_CHARS: usize = 64;

/// One Account's projected Membership in this Space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize, TS)]
#[ts(export_to = "identity.ts")]
pub struct Account {
    /// The Space-local Account identifier.
    pub id: Id,
    /// The Membership's display name.
    pub display_name: String,
    /// Whether the Membership administers the Space.
    pub is_admin: bool,
    /// The role the Membership holds in this Space.
    pub role: Role,
}

impl Account {
    /// Returns whether this Account administers the Space.
    #[must_use]
    pub const fn administers(&self) -> bool {
        self.role.administers()
    }

    /// Returns whether this Account owns the Space.
    #[must_use]
    pub const fn owns(&self) -> bool {
        self.role.owns()
    }
}

impl SqliteIdentity {
    /// Returns the Space Owner, once its Membership exists.
    pub async fn owner_account(&self) -> Result<Option<Account>, IdentityError> {
        let row = sqlx::query(
            "SELECT id, display_name, is_admin, role FROM accounts \
             WHERE role = 'owner' LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref().map(account_from_row).transpose()
    }

    /// Returns every Space-local Account identifier.
    pub async fn account_ids(&self) -> Result<Vec<Id>, IdentityError> {
        let rows = sqlx::query("SELECT id FROM accounts")
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(|row| {
                let id: String = row.try_get("id")?;
                id.parse().map_err(|_| IdentityError::Corrupt)
            })
            .collect()
    }

    /// Returns every Space-local Account's stored role.
    pub async fn account_roles(
        &self,
    ) -> Result<std::collections::HashMap<Id, Role>, IdentityError> {
        let rows = sqlx::query("SELECT id, role FROM accounts")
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
        let updated = sqlx::query(
            "UPDATE accounts SET role = ?, is_admin = ? \
             WHERE id = ? AND (role <> ? OR is_admin <> ?)",
        )
        .bind(role.as_str())
        .bind(role.administers())
        .bind(account.to_string())
        .bind(role.as_str())
        .bind(role.administers())
        .execute(&self.pool)
        .await?;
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

pub(super) fn account_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Account, IdentityError> {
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

pub(crate) fn validate_display_name(display_name: &str) -> Result<String, IdentityError> {
    let trimmed = display_name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_DISPLAY_NAME_CHARS {
        return Err(IdentityError::InvalidName);
    }
    Ok(trimmed.to_owned())
}

/// Trims an optional passkey name and rejects text a credential list cannot show.
pub fn normalize_passkey_name(name: Option<&str>) -> Result<Option<String>, IdentityError> {
    let Some(name) = name else {
        return Ok(None);
    };
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }
    if trimmed.chars().count() > MAX_PASSKEY_NAME_CHARS
        || trimmed.chars().any(|character| {
            character.is_control()
                || matches!(
                    character,
                    '\u{061C}'
                        | '\u{200E}'..='\u{200F}'
                        | '\u{202A}'..='\u{202E}'
                        | '\u{2066}'..='\u{2069}'
                )
        })
    {
        return Err(IdentityError::InvalidPasskeyName);
    }
    Ok(Some(trimmed.to_owned()))
}

pub(crate) fn hash_password(password: &str) -> Result<String, IdentityError> {
    Ok(Argon2::default()
        .hash_password(password.as_bytes())?
        .to_string())
}

/// Checks a password against a stored hash without revealing a bad hash.
pub(crate) fn password_matches(stored: &str, password: &str) -> bool {
    let Ok(parsed) = PasswordHash::new(stored) else {
        return false;
    };
    Argon2::default()
        .verify_password(password.as_bytes(), &parsed)
        .is_ok()
}
