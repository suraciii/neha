//! SQLite implementation of the Hosting storage seam.

use std::collections::HashMap;
use std::path::Path;
use std::sync::{Arc, RwLock};
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::seq::Seq;
use neha::time::Timestamp;
use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Row, SqlitePool};

use super::{SESSION_AGE_TTL_SECS, SESSION_IDLE_TTL_SECS};

use super::{
    DATABASE_FILE, DELETED_SPACE_RETENTION, EmailChange, Handoff, HostAccount, HostBackend,
    HostBackendInternal, HostError, HostInvitation, HostSession, HostSpace, HostSpaceInvitation,
    HostSpaceInvitationSummary, HostSpaceMember, HostStore, OfflineRecovery, SCHEMA_VERSION,
    SessionRevocation, SpaceInvitationLookup, SpaceLeave, SpaceSession, email_change_code_purpose,
    normalize_email, normalize_invitation_label, normalize_username, pairwise_subject,
    reset_code_purpose, space_invitation_token,
};

/// The SQLite Hosting backend.
pub(crate) struct SqliteHostStore {
    pool: SqlitePool,
    subject_key: RwLock<Option<[u8; 32]>>,
}

mod billing;
mod security;

pub(super) trait FromSqliteRow: Sized {
    fn from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Self, sqlx::Error>;
}

impl FromSqliteRow for HostAccount {
    fn from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Self, sqlx::Error> {
        let id: String = row.try_get("id")?;
        Ok(Self {
            id: id.parse().map_err(|_| sqlx::Error::RowNotFound)?,
            email: row.try_get("email")?,
            username: row.try_get("username")?,
            email_verified: row.try_get::<i64, _>("email_verified")? != 0,
            display_name: row.try_get("display_name")?,
            is_operator: row.try_get::<i64, _>("is_operator")? != 0,
            space_quota: u32::try_from(row.try_get::<i64, _>("space_quota")?).unwrap_or(0),
            status: row.try_get("status")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

impl FromSqliteRow for HostInvitation {
    fn from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Self, sqlx::Error> {
        let id: String = row.try_get("id")?;
        let created_by: String = row.try_get("created_by")?;
        let used_by: Option<String> = row.try_get("used_by")?;
        Ok(Self {
            id: id.parse().map_err(|_| sqlx::Error::RowNotFound)?,
            quota: u32::try_from(row.try_get::<i64, _>("quota")?)
                .map_err(|_| sqlx::Error::RowNotFound)?,
            created_by: created_by.parse().map_err(|_| sqlx::Error::RowNotFound)?,
            created_at: row.try_get("created_at")?,
            expires_at: row.try_get("expires_at")?,
            used_at: row.try_get("used_at")?,
            used_by: used_by
                .map(|id| id.parse().map_err(|_| sqlx::Error::RowNotFound))
                .transpose()?,
            expires: row.try_get::<i64, _>("expires")? != 0,
        })
    }
}

impl FromSqliteRow for HostSpaceMember {
    fn from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Self, sqlx::Error> {
        let account_id: String = row.try_get("account_id")?;
        Ok(Self {
            account_id: account_id.parse().map_err(|_| sqlx::Error::RowNotFound)?,
            email: row.try_get("email")?,
            username: row.try_get("username")?,
            display_name: row.try_get("display_name")?,
            role: row.try_get("role")?,
            joined_at: row.try_get("joined_at")?,
            is_operator: row.try_get::<i64, _>("is_operator")? != 0,
            has_authenticator: row.try_get::<i64, _>("has_authenticator")? != 0,
            subject: row.try_get("subject")?,
        })
    }
}

impl FromSqliteRow for HostSpaceInvitation {
    fn from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Self, sqlx::Error> {
        let id: String = row.try_get("id")?;
        let space_id: String = row.try_get("space_id")?;
        let created_by: String = row.try_get("created_by")?;
        let used_by: Option<String> = row.try_get("used_by")?;
        Ok(Self {
            id: id.parse().map_err(|_| sqlx::Error::RowNotFound)?,
            space_id: space_id.parse().map_err(|_| sqlx::Error::RowNotFound)?,
            created_by: created_by.parse().map_err(|_| sqlx::Error::RowNotFound)?,
            created_at: row.try_get("created_at")?,
            expires_at: row.try_get("expires_at")?,
            used_at: row.try_get("used_at")?,
            used_by: used_by
                .map(|id| id.parse().map_err(|_| sqlx::Error::RowNotFound))
                .transpose()?,
            revoked_at: row.try_get("revoked_at")?,
            label: row.try_get("label")?,
            max_uses: u32::try_from(row.try_get::<i64, _>("max_uses")?).unwrap_or(1),
            use_count: u32::try_from(row.try_get::<i64, _>("use_count")?).unwrap_or(0),
        })
    }
}

impl FromSqliteRow for HostSpace {
    fn from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Self, sqlx::Error> {
        let id: String = row.try_get("id")?;
        let owner: String = row.try_get("owner_account_id")?;
        Ok(Self {
            id: id.parse().map_err(|_| sqlx::Error::RowNotFound)?,
            address: row.try_get("address")?,
            name: row.try_get("name")?,
            owner_account_id: owner.parse().map_err(|_| sqlx::Error::RowNotFound)?,
            status: row.try_get("status")?,
            created_at: row.try_get("created_at")?,
            deleted_at: row.try_get("deleted_at")?,
            directory_synced_seq: row
                .try_get::<Option<i64>, _>("directory_synced_seq")?
                .and_then(Seq::from_i64)
                .filter(|seq| *seq > Seq::ZERO),
        })
    }
}

impl SqliteHostStore {
    /// Opens the deployment database under `root/host`.
    pub async fn open(root: &Path) -> Result<Self, HostError> {
        let directory = root.join("host");
        std::fs::create_dir_all(&directory)?;
        let options = SqliteConnectOptions::new()
            .filename(directory.join(DATABASE_FILE))
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(4)
            .connect_with(options.clone())
            .await?;
        migrate(&pool).await?;

        Ok(Self {
            pool,
            subject_key: RwLock::new(None),
        })
    }

    /// Opens the existing deployment database without creating or migrating it.
    pub async fn open_offline(root: &Path) -> Result<HostStore, HostError> {
        let path = root.join("host").join(DATABASE_FILE);
        let metadata = std::fs::symlink_metadata(&path).map_err(|error| {
            if error.kind() == std::io::ErrorKind::NotFound {
                HostError::Invalid(format!(
                    "{} does not exist; start the deployment once before recovering an Account",
                    path.display()
                ))
            } else {
                HostError::Io(error)
            }
        })?;
        if !metadata.is_file() {
            return Err(HostError::Invalid(format!(
                "{} is not a regular Host database",
                path.display()
            )));
        }
        let options = SqliteConnectOptions::new()
            .filename(&path)
            .create_if_missing(false)
            .synchronous(SqliteSynchronous::Normal)
            .busy_timeout(Duration::from_secs(5));
        let pool = SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await?;
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&pool)
            .await?;
        if version > SCHEMA_VERSION {
            pool.close().await;
            return Err(HostError::Invalid(
                "the Host database is newer than this build".to_owned(),
            ));
        }
        Ok(HostStore::from_backend_at(
            Arc::new(Self {
                pool,
                subject_key: RwLock::new(None),
            }),
            version,
        ))
    }

    pub(crate) fn set_subject_key(&self, key: [u8; 32]) {
        *self
            .subject_key
            .write()
            .unwrap_or_else(|poisoned| poisoned.into_inner()) = Some(key);
    }

    fn subject_for(&self, space_id: Id, account_id: Id) -> Option<String> {
        (*self
            .subject_key
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner()))
        .map(|key| pairwise_subject(&key, space_id, account_id))
    }

    /// Returns whether any account exists.
    pub async fn has_accounts(&self) -> Result<bool, HostError> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
            .fetch_one(&self.pool)
            .await?;
        Ok(count > 0)
    }

    /// Creates one account, returning it.
    pub async fn create_account(
        &self,
        email: &str,
        display_name: &str,
        password_hash: &str,
        is_operator: bool,
        space_quota: u32,
    ) -> Result<HostAccount, HostError> {
        let email = normalize_email(email)?;
        let display_name = display_name.trim();
        if display_name.is_empty() || display_name.chars().count() > 64 {
            return Err(HostError::InvalidDisplayName);
        }
        let id = Id::new();
        let created_at = Timestamp::now().as_microseconds();
        let inserted = sqlx::query(
            "INSERT INTO accounts \
             (id, email, display_name, password_hash, is_operator, space_quota, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id.to_string())
        .bind(&email)
        .bind(display_name)
        .bind(password_hash)
        .bind(is_operator)
        .bind(i64::from(space_quota))
        .bind(created_at)
        .execute(&self.pool)
        .await;
        match inserted {
            Ok(_) => {}
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(HostError::EmailTaken);
            }
            Err(error) => return Err(error.into()),
        }

        Ok(HostAccount {
            id,
            email: Some(email),
            username: None,
            email_verified: false,
            display_name: display_name.to_owned(),
            is_operator,
            space_quota,
            status: "active".to_owned(),
            created_at,
        })
    }

    /// Creates one Local Account, returning it.
    pub async fn create_local_account(
        &self,
        username: &str,
        display_name: &str,
        password_hash: &str,
        is_operator: bool,
        space_quota: u32,
    ) -> Result<HostAccount, HostError> {
        let username = normalize_username(username)?;
        super::HostStore::validate_local_signup(&username, display_name)?;
        let display_name = display_name.trim();
        let id = Id::new();
        let created_at = Timestamp::now().as_microseconds();
        let inserted = sqlx::query(
            "INSERT INTO accounts \
             (id, username, display_name, password_hash, is_operator, space_quota, created_at) \
             VALUES (?, ?, ?, ?, ?, ?, ?)",
        )
        .bind(id.to_string())
        .bind(&username)
        .bind(display_name)
        .bind(password_hash)
        .bind(is_operator)
        .bind(i64::from(space_quota))
        .bind(created_at)
        .execute(&self.pool)
        .await;
        match inserted {
            Ok(_) => {}
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(HostError::UsernameTaken);
            }
            Err(error) => return Err(error.into()),
        }
        Ok(HostAccount {
            id,
            email: None,
            username: Some(username),
            email_verified: false,
            display_name: display_name.to_owned(),
            is_operator,
            space_quota,
            status: "active".to_owned(),
            created_at,
        })
    }

    /// Claims the first Operator in one write transaction.
    ///
    /// The "no accounts yet" check, the one-time token, and the insert commit
    /// together, so two setup requests cannot make two Operators and a bad
    /// field never spends the token.
    pub async fn claim_operator(
        &self,
        token_hash: &[u8; 32],
        email: &str,
        display_name: &str,
        password_hash: &str,
        space_quota: u32,
    ) -> Result<HostAccount, HostError> {
        let email = normalize_email(email)?;
        let display_name = display_name.trim();
        if display_name.is_empty() || display_name.chars().count() > 64 {
            return Err(HostError::InvalidDisplayName);
        }
        let id = Id::new();
        let created_at = Timestamp::now().as_microseconds();
        let mut connection = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await?;
        let result = async {
            let accounts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
                .fetch_one(&mut *connection)
                .await?;
            if accounts > 0 {
                return Err(HostError::AlreadyInitialized);
            }
            let claimed = sqlx::query(
                "UPDATE operator_tokens SET used_at = ? \
                 WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?",
            )
            .bind(created_at)
            .bind(token_hash.as_slice())
            .bind(created_at)
            .execute(&mut *connection)
            .await?;
            if claimed.rows_affected() == 0 {
                return Err(HostError::Token);
            }
            sqlx::query(
                "INSERT INTO accounts \
                 (id, email, display_name, password_hash, is_operator, space_quota, created_at) \
                 VALUES (?, ?, ?, ?, 1, ?, ?)",
            )
            .bind(id.to_string())
            .bind(&email)
            .bind(display_name)
            .bind(password_hash)
            .bind(i64::from(space_quota))
            .bind(created_at)
            .execute(&mut *connection)
            .await?;

            Ok(HostAccount {
                id,
                email: Some(email),
                username: None,
                email_verified: false,
                display_name: display_name.to_owned(),
                is_operator: true,
                space_quota,
                status: "active".to_owned(),
                created_at,
            })
        }
        .await;
        match result {
            Ok(account) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(account)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    /// Claims the first Local Operator in one write transaction.
    pub async fn claim_local_operator(
        &self,
        token_hash: &[u8; 32],
        username: &str,
        display_name: &str,
        password_hash: &str,
        space_quota: u32,
    ) -> Result<HostAccount, HostError> {
        let username = normalize_username(username)?;
        super::HostStore::validate_local_signup(&username, display_name)?;
        let display_name = display_name.trim();
        let id = Id::new();
        let created_at = Timestamp::now().as_microseconds();
        let mut connection = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await?;
        let result = async {
            let accounts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
                .fetch_one(&mut *connection)
                .await?;
            if accounts > 0 {
                return Err(HostError::AlreadyInitialized);
            }
            let claimed = sqlx::query(
                "UPDATE operator_tokens SET used_at = ? \
                 WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?",
            )
            .bind(created_at)
            .bind(token_hash.as_slice())
            .bind(created_at)
            .execute(&mut *connection)
            .await?;
            if claimed.rows_affected() == 0 {
                return Err(HostError::Token);
            }
            sqlx::query(
                "INSERT INTO accounts \
                 (id, username, display_name, password_hash, is_operator, space_quota, created_at) \
                 VALUES (?, ?, ?, ?, 1, ?, ?)",
            )
            .bind(id.to_string())
            .bind(&username)
            .bind(display_name)
            .bind(password_hash)
            .bind(i64::from(space_quota))
            .bind(created_at)
            .execute(&mut *connection)
            .await?;
            Ok(HostAccount {
                id,
                email: None,
                username: Some(username),
                email_verified: false,
                display_name: display_name.to_owned(),
                is_operator: true,
                space_quota,
                status: "active".to_owned(),
                created_at,
            })
        }
        .await;
        match result {
            Ok(account) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(account)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    /// Checks, without spending anything, whether setup can run.
    pub async fn setup_ready(&self, token_hash: &[u8; 32]) -> Result<(), HostError> {
        let accounts: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
            .fetch_one(&self.pool)
            .await?;
        if accounts > 0 {
            return Err(HostError::AlreadyInitialized);
        }
        let now = Timestamp::now().as_microseconds();
        let valid: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM operator_tokens \
             WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?",
        )
        .bind(token_hash.as_slice())
        .bind(now)
        .fetch_optional(&self.pool)
        .await?;
        if valid.is_none() {
            return Err(HostError::Token);
        }
        Ok(())
    }

    /// Returns the account one email names, with its password hash.
    pub async fn account_by_email(
        &self,
        email: &str,
    ) -> Result<Option<(HostAccount, String)>, HostError> {
        let email = normalize_email(email)?;
        let row = sqlx::query(accounts_query("WHERE email = ?"))
            .bind(&email)
            .fetch_optional(&self.pool)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let hash: String = row.try_get("password_hash")?;
        Ok(Some((HostAccount::from_row(&row)?, hash)))
    }

    /// Returns the Account one username names, with its password hash.
    pub async fn account_by_username(
        &self,
        username: &str,
    ) -> Result<Option<(HostAccount, String)>, HostError> {
        let username = normalize_username(username)?;
        let row = sqlx::query(accounts_query("WHERE lower(username) = ?"))
            .bind(&username)
            .fetch_optional(&self.pool)
            .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let hash: String = row.try_get("password_hash")?;
        Ok(Some((HostAccount::from_row(&row)?, hash)))
    }

    /// Creates a one-time email code, replacing any unused code for the same
    /// purpose and address.
    pub async fn create_email_code(
        &self,
        purpose: &str,
        email: &str,
        ttl: Duration,
    ) -> Result<String, HostError> {
        let email = normalize_email(email)?;
        let code = random_email_code();
        let code_hash = hash_email_code(purpose, &email, &code);
        let created_at = Timestamp::now().as_microseconds();
        let expires_at =
            created_at.saturating_add(i64::try_from(ttl.as_micros()).unwrap_or(i64::MAX));
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        sqlx::query(
            "DELETE FROM email_codes \
             WHERE purpose = ? AND email = ? AND used_at IS NULL",
        )
        .bind(purpose)
        .bind(&email)
        .execute(&mut *transaction)
        .await?;
        sqlx::query(
            "INSERT INTO email_codes \
             (id, purpose, email, code_hash, created_at, expires_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(Id::new().to_string())
        .bind(purpose)
        .bind(&email)
        .bind(code_hash.as_slice())
        .bind(created_at)
        .bind(expires_at)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(code)
    }

    /// Spends one live email code, limiting incorrect attempts.
    pub async fn consume_email_code(
        &self,
        purpose: &str,
        email: &str,
        code: &str,
    ) -> Result<bool, HostError> {
        let email = normalize_email(email)?;
        let now = Timestamp::now().as_microseconds();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let valid = verify_code_tx(&mut transaction, purpose, &email, code, now).await?;
        transaction.commit().await?;
        Ok(valid)
    }

    /// Verifies and spends one Account email code inside the caller's write
    /// transaction, so a later business failure rolls the spend back.
    pub async fn verify_account_email(
        &self,
        account_id: Id,
        email: &str,
        code: &str,
    ) -> Result<Option<HostAccount>, HostError> {
        let email = normalize_email(email)?;
        let now = Timestamp::now().as_microseconds();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let result = async {
            let exists: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM accounts WHERE id = ? AND email = ?")
                    .bind(account_id.to_string())
                    .bind(&email)
                    .fetch_optional(&mut *transaction)
                    .await?;
            if exists.is_none() {
                return Ok(None);
            }
            if !verify_code_tx(&mut transaction, "account", &email, code, now).await? {
                return Ok(None);
            }
            let updated =
                sqlx::query("UPDATE accounts SET email_verified = 1 WHERE id = ? AND email = ?")
                    .bind(account_id.to_string())
                    .bind(&email)
                    .execute(&mut *transaction)
                    .await?;
            if updated.rows_affected() == 0 {
                return Ok(None);
            }
            let row = sqlx::query(accounts_query("WHERE id = ?"))
                .bind(account_id.to_string())
                .fetch_one(&mut *transaction)
                .await?;
            Ok(Some(HostAccount::from_row(&row)?))
        }
        .await;
        match result {
            Ok(account) => {
                transaction.commit().await?;
                Ok(account)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    /// Checks a code without consuming it, counting one wrong attempt.
    pub async fn check_email_code(
        &self,
        purpose: &str,
        email: &str,
        code: &str,
    ) -> Result<bool, HostError> {
        let code_hash = hash_email_code(purpose, email, code);
        let now = Timestamp::now().as_microseconds();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let row = sqlx::query(
            "SELECT id, code_hash, attempts, expires_at FROM email_codes \
             WHERE purpose = ? AND email = ? AND used_at IS NULL \
             ORDER BY created_at DESC LIMIT 1",
        )
        .bind(purpose)
        .bind(email)
        .fetch_optional(&mut *transaction)
        .await?;
        let valid = if let Some(row) = row {
            let attempts: i64 = row.try_get("attempts")?;
            let expires_at: i64 = row.try_get("expires_at")?;
            if attempts >= 5 || expires_at <= now {
                false
            } else {
                let id: String = row.try_get("id")?;
                let stored: Vec<u8> = row.try_get("code_hash")?;
                use subtle::ConstantTimeEq as _;
                if bool::from(stored.as_slice().ct_eq(code_hash.as_slice())) {
                    true
                } else {
                    sqlx::query("UPDATE email_codes SET attempts = ? WHERE id = ?")
                        .bind(attempts + 1)
                        .bind(id)
                        .execute(&mut *transaction)
                        .await?;
                    false
                }
            }
        } else {
            false
        };
        transaction.commit().await?;
        Ok(valid)
    }

    /// Sets one Account's password hash, returning whether the Account exists.
    pub async fn set_password_hash(
        &self,
        account_id: Id,
        password_hash: &str,
    ) -> Result<bool, HostError> {
        let updated = sqlx::query("UPDATE accounts SET password_hash = ? WHERE id = ?")
            .bind(password_hash)
            .bind(account_id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(updated.rows_affected() > 0)
    }

    /// Changes a password and revokes every root and Space Session in one
    /// transaction, returning exactly the Sessions and credentials it removed.
    pub(crate) async fn reset_password(
        &self,
        account_id: Id,
        email: &str,
        code: &str,
        password_hash: &str,
    ) -> Result<Option<SessionRevocation>, HostError> {
        let email = normalize_email(email)?;
        let now = Timestamp::now().as_microseconds();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let result = async {
            let verified: Option<i64> = sqlx::query_scalar(
                "SELECT email_verified FROM accounts WHERE id = ? AND email = ?",
            )
            .bind(account_id.to_string())
            .bind(&email)
            .fetch_optional(&mut *transaction)
            .await?;
            if verified != Some(1)
                || !verify_code_tx(
                    &mut transaction,
                    &reset_code_purpose(account_id),
                    &email,
                    code,
                    now,
                )
                .await?
            {
                return Ok(None);
            }
            let updated =
                sqlx::query("UPDATE accounts SET password_hash = ? WHERE id = ? AND email = ?")
                    .bind(password_hash)
                    .bind(account_id.to_string())
                    .bind(&email)
                    .execute(&mut *transaction)
                    .await?;
            if updated.rows_affected() == 0 {
                return Ok(None);
            }
            let removed: Vec<String> =
                sqlx::query_scalar("DELETE FROM sessions WHERE account_id = ? RETURNING id")
                    .bind(account_id.to_string())
                    .fetch_all(&mut *transaction)
                    .await?;
            let sessions = removed
                .into_iter()
                .map(|id| {
                    id.parse()
                        .map_err(|_| HostError::Invalid("bad session id".to_owned()))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let rows: Vec<(String, String)> = sqlx::query_as(
                "DELETE FROM space_sessions WHERE account_id = ? \
                 RETURNING space_id, host_session_id",
            )
            .bind(account_id.to_string())
            .fetch_all(&mut *transaction)
            .await?;
            let credentials = parse_revocation_credentials(rows)?;
            Ok(Some(SessionRevocation {
                account_id,
                sessions,
                credentials,
            }))
        }
        .await;
        match result {
            Ok(revoked) => {
                transaction.commit().await?;
                Ok(revoked)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    /// Returns one account by identifier.
    pub async fn account(&self, account: Id) -> Result<Option<HostAccount>, HostError> {
        let row = sqlx::query(accounts_query("WHERE id = ?"))
            .bind(account.to_string())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref()
            .map(HostAccount::from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Returns the first Operator Account, oldest first.
    pub async fn operator_account(&self) -> Result<Option<HostAccount>, HostError> {
        let row = sqlx::query(accounts_query(
            "WHERE is_operator = 1 ORDER BY created_at, rowid LIMIT 1",
        ))
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref()
            .map(HostAccount::from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Returns every Account, oldest first.
    pub async fn all_accounts(&self) -> Result<Vec<HostAccount>, HostError> {
        let rows = sqlx::query(accounts_query("ORDER BY created_at, rowid"))
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(HostAccount::from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Returns display labels (`email`, else `username`, else `display_name`)
    /// for the requested Account identifiers only.
    pub async fn account_labels_by_ids(
        &self,
        ids: &[Id],
    ) -> Result<std::collections::HashMap<Id, String>, HostError> {
        if ids.is_empty() {
            return Ok(std::collections::HashMap::new());
        }
        let mut unique: Vec<Id> = ids.to_vec();
        unique.sort_unstable();
        unique.dedup();
        let mut labels = std::collections::HashMap::with_capacity(unique.len());
        for chunk in unique.chunks(500) {
            let mut builder = sqlx::QueryBuilder::new(
                "SELECT id, email, username, display_name FROM accounts WHERE id IN (",
            );
            let mut separated = builder.separated(", ");
            for id in chunk {
                separated.push_bind(id.to_string());
            }
            separated.push_unseparated(")");
            let rows = builder.build().fetch_all(&self.pool).await?;
            for row in rows {
                let id_str: String = row.try_get("id")?;
                let id: Id = id_str
                    .parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))?;
                let email: Option<String> = row.try_get("email")?;
                let username: Option<String> = row.try_get("username")?;
                let display_name: String = row.try_get("display_name")?;
                let label = email.or(username).unwrap_or(display_name);
                labels.insert(id, label);
            }
        }
        Ok(labels)
    }

    /// Sets one Account's status, returning whether the Account exists.
    pub async fn set_account_status(&self, id: Id, status: &str) -> Result<bool, HostError> {
        if !matches!(status, "active" | "disabled") {
            return Err(HostError::Invalid(
                "an Account status must be active or disabled".to_owned(),
            ));
        }
        let updated = sqlx::query("UPDATE accounts SET status = ? WHERE id = ?")
            .bind(status)
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(updated.rows_affected() > 0)
    }

    /// Creates one Account invitation and returns its bearer token once.
    pub async fn create_account_invitation(
        &self,
        created_by: Id,
        quota: u32,
        ttl: Duration,
    ) -> Result<(String, HostInvitation), HostError> {
        if !(1..=100).contains(&quota) {
            return Err(HostError::Invitation(
                "an invitation quota is between 1 and 100",
            ));
        }
        let token = random_token();
        let token_hash = hash_token(&token);
        let id = Id::new();
        let created_at = Timestamp::now().as_microseconds();
        let expires_at = created_at
            .checked_add(i64::try_from(ttl.as_micros()).unwrap_or(i64::MAX))
            .ok_or_else(|| HostError::Invitation("the invitation lifetime is too long"))?;
        sqlx::query(
            "INSERT INTO account_invitations \
             (id, token_hash, quota, created_by, created_at, expires_at) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(id.to_string())
        .bind(token_hash.as_slice())
        .bind(i64::from(quota))
        .bind(created_by.to_string())
        .bind(created_at)
        .bind(expires_at)
        .execute(&self.pool)
        .await?;

        Ok((
            token,
            HostInvitation {
                id,
                quota,
                created_by,
                created_at,
                expires_at,
                used_at: None,
                used_by: None,
                expires: expires_at <= created_at,
            },
        ))
    }

    /// Returns every Account invitation, newest first, without bearer tokens.
    pub async fn list_account_invitations(&self) -> Result<Vec<HostInvitation>, HostError> {
        let now = Timestamp::now().as_microseconds();
        let rows = sqlx::query(
            "SELECT id, quota, created_by, created_at, expires_at, used_at, used_by, \
                    expires_at <= ? AS expires \
             FROM account_invitations ORDER BY created_at DESC, rowid DESC",
        )
        .bind(now)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(HostInvitation::from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Revokes one unused Account invitation.
    pub async fn revoke_account_invitation(&self, id: Id) -> Result<bool, HostError> {
        let revoked =
            sqlx::query("DELETE FROM account_invitations WHERE id = ? AND used_at IS NULL")
                .bind(id.to_string())
                .execute(&self.pool)
                .await?;
        Ok(revoked.rows_affected() > 0)
    }

    /// Returns an invitation's quota without consuming it.
    pub async fn live_invitation_quota(&self, token: &str) -> Result<Option<u32>, HostError> {
        let now = Timestamp::now().as_microseconds();
        let token_hash = hash_token(token);
        let quota: Option<i64> = sqlx::query_scalar(LIVE_INVITATION_QUOTA_SQL)
            .bind(token_hash.as_slice())
            .bind(now)
            .fetch_optional(&self.pool)
            .await?;
        Ok(quota.and_then(|quota| u32::try_from(quota).ok()))
    }

    /// Creates an Account from one invitation and consumes it atomically.
    #[allow(clippy::too_many_arguments)]
    pub async fn redeem_account_invitation(
        &self,
        token: &str,
        email: &str,
        display_name: &str,
        password_hash: &str,
        session_hash: &[u8; 32],
        email_code: Option<&str>,
        require_code: bool,
    ) -> Result<HostAccount, HostError> {
        super::HostStore::validate_signup(email, display_name)?;
        let email = normalize_email(email)?;
        let display_name = display_name.trim();
        let token_hash = hash_token(token);
        let id = Id::new();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let now = Timestamp::now().as_microseconds();
        let connection = &mut *transaction;
        let result = async {
            let quota: i64 = sqlx::query_scalar(LIVE_INVITATION_QUOTA_SQL)
                .bind(token_hash.as_slice())
                .bind(now)
                .fetch_optional(&mut *connection)
                .await?
                .ok_or(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ))?;
            let quota = u32::try_from(quota)
                .map_err(|_| HostError::Invitation("the invitation quota is invalid"))?;
            if require_code
                && !verify_code_tx(
                    &mut *connection,
                    "invite",
                    &email,
                    email_code.unwrap_or_default(),
                    now,
                )
                .await?
            {
                return Err(HostError::Invalid(
                    "the email code is not valid or has expired".to_owned(),
                ));
            }
            let inserted = sqlx::query(
                "INSERT INTO accounts \
                 (id, email, display_name, password_hash, is_operator, space_quota, \
                  email_verified, created_at) \
                 VALUES (?, ?, ?, ?, 0, ?, ?, ?)",
            )
            .bind(id.to_string())
            .bind(&email)
            .bind(display_name)
            .bind(password_hash)
            .bind(i64::from(quota))
            .bind(i64::from(require_code))
            .bind(now)
            .execute(&mut *connection)
            .await;
            match inserted {
                Ok(_) => {}
                Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                    return Err(HostError::EmailTaken);
                }
                Err(error) => return Err(error.into()),
            }
            let consumed = sqlx::query(
                "UPDATE account_invitations SET used_at = ?, used_by = ? \
                 WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?",
            )
            .bind(now)
            .bind(id.to_string())
            .bind(token_hash.as_slice())
            .bind(now)
            .execute(&mut *connection)
            .await?;
            if consumed.rows_affected() == 0 {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            sqlx::query(
                "INSERT INTO sessions \
                 (id, token_hash, account_id, kind, name, created_at, last_seen) \
                 VALUES (?, ?, ?, 'invitation', 'Invitation', ?, ?)",
            )
            .bind(Id::new().to_string())
            .bind(session_hash.as_slice())
            .bind(id.to_string())
            .bind(now)
            .bind(now)
            .execute(&mut *connection)
            .await?;

            Ok(HostAccount {
                id,
                email: Some(email),
                username: None,
                email_verified: require_code,
                display_name: display_name.to_owned(),
                is_operator: false,
                space_quota: quota,
                status: "active".to_owned(),
                created_at: now,
            })
        }
        .await?;
        transaction.commit().await?;
        Ok(result)
    }

    /// Applies one invitation to an existing Account, consuming it only when
    /// the invitation raises the Account's quota.
    pub async fn accept_account_invitation(
        &self,
        token: &str,
        account_id: Id,
    ) -> Result<(HostAccount, bool), HostError> {
        let token_hash = hash_token(token);
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let now = Timestamp::now().as_microseconds();
        let connection = &mut *transaction;
        let result = async {
            let quota: i64 = sqlx::query_scalar(LIVE_INVITATION_QUOTA_SQL)
                .bind(token_hash.as_slice())
                .bind(now)
                .fetch_optional(&mut *connection)
                .await?
                .ok_or(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ))?;
            let quota = u32::try_from(quota)
                .map_err(|_| HostError::Invitation("the invitation quota is invalid"))?;
            let row = sqlx::query(accounts_query("WHERE id = ?"))
                .bind(account_id.to_string())
                .fetch_one(&mut *connection)
                .await
                .map_err(|error| match error {
                    sqlx::Error::RowNotFound => {
                        HostError::Invitation("the Account is no longer available")
                    }
                    other => other.into(),
                })?;
            let mut account = HostAccount::from_row(&row)?;
            if account.space_quota >= quota {
                return Ok((account, false));
            }
            sqlx::query("UPDATE accounts SET space_quota = ? WHERE id = ?")
                .bind(i64::from(quota))
                .bind(account_id.to_string())
                .execute(&mut *connection)
                .await?;
            let consumed = sqlx::query(
                "UPDATE account_invitations SET used_at = ?, used_by = ? \
                 WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?",
            )
            .bind(now)
            .bind(account_id.to_string())
            .bind(token_hash.as_slice())
            .bind(now)
            .execute(&mut *connection)
            .await?;
            if consumed.rows_affected() == 0 {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            account.space_quota = quota;
            Ok((account, true))
        }
        .await?;
        transaction.commit().await?;
        Ok(result)
    }

    /// Freezes one Account and removes every root Session atomically.
    pub async fn disable_account(&self, id: Id) -> Result<Vec<Id>, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let updated = sqlx::query("UPDATE accounts SET status = 'disabled' WHERE id = ?")
            .bind(id.to_string())
            .execute(&mut *transaction)
            .await?;
        if updated.rows_affected() == 0 {
            return Err(HostError::Invalid("no such Account".to_owned()));
        }
        let rows = sqlx::query_scalar::<_, String>("SELECT id FROM sessions WHERE account_id = ?")
            .bind(id.to_string())
            .fetch_all(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM sessions WHERE account_id = ?")
            .bind(id.to_string())
            .execute(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM space_sessions WHERE account_id = ?")
            .bind(id.to_string())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        rows.into_iter()
            .map(|id| {
                id.parse()
                    .map_err(|_| HostError::Invalid("bad session id".to_owned()))
            })
            .collect()
    }

    /// Stores one host session only if the Account's password and expected
    /// address did not change.
    pub async fn create_session_checked(
        &self,
        account: Id,
        password_hash: &str,
        expected_email: Option<&str>,
        kind: &str,
        name: &str,
        token_hash: &[u8; 32],
    ) -> Result<HostSession, HostError> {
        let id = Id::new();
        let now = Timestamp::now().as_microseconds();
        let inserted = sqlx::query(
            "INSERT INTO sessions (id, token_hash, account_id, kind, name, created_at, last_seen) \
             SELECT ?, ?, ?, ?, ?, ?, ? \
             WHERE EXISTS (SELECT 1 FROM accounts \
                           WHERE id = ? AND status = 'active' AND password_hash = ? \
                             AND (? IS NULL OR email = ?)) \
                AND NOT EXISTS (SELECT 1 FROM authenticators \
                                WHERE account_id = ? AND confirmed = 1)",
        )
        .bind(id.to_string())
        .bind(token_hash.as_slice())
        .bind(account.to_string())
        .bind(kind)
        .bind(name)
        .bind(now)
        .bind(now)
        .bind(account.to_string())
        .bind(password_hash)
        .bind(expected_email)
        .bind(expected_email)
        .bind(account.to_string())
        .execute(&self.pool)
        .await?;
        if inserted.rows_affected() == 0 {
            let (matches, confirmed, email): (i64, i64, Option<String>) = sqlx::query_as(
                "SELECT COUNT(*), \
                   (SELECT COUNT(*) FROM authenticators WHERE account_id = ? AND confirmed = 1), \
                   (SELECT email FROM accounts WHERE id = ?) \
                 FROM accounts WHERE id = ? AND status = 'active' AND password_hash = ?",
            )
            .bind(account.to_string())
            .bind(account.to_string())
            .bind(account.to_string())
            .bind(password_hash)
            .fetch_one(&self.pool)
            .await?;
            if matches == 1
                && expected_email.is_some_and(|expected| email.as_deref() != Some(expected))
            {
                return Err(HostError::AccountDisabled);
            }
            if matches == 1 && confirmed != 0 {
                return Err(HostError::AuthenticatorRequired);
            }
            return Err(HostError::AccountDisabled);
        }
        Ok(HostSession {
            id,
            account_id: account,
            kind: kind.to_owned(),
            name: name.to_owned(),
            passkey_id: None,
            created_at: now,
            last_seen: now,
        })
    }

    /// Stores one host session and returns it.
    pub async fn create_session(
        &self,
        account: Id,
        kind: &str,
        name: &str,
        token_hash: &[u8; 32],
    ) -> Result<HostSession, HostError> {
        let id = Id::new();
        let now = Timestamp::now().as_microseconds();
        let inserted = sqlx::query(
            "INSERT INTO sessions (id, token_hash, account_id, kind, name, created_at, last_seen) \
             SELECT ?, ?, ?, ?, ?, ?, ? \
             WHERE EXISTS (SELECT 1 FROM accounts WHERE id = ? AND status = 'active')",
        )
        .bind(id.to_string())
        .bind(token_hash.as_slice())
        .bind(account.to_string())
        .bind(kind)
        .bind(name)
        .bind(now)
        .bind(now)
        .bind(account.to_string())
        .execute(&self.pool)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(HostError::AccountDisabled);
        }

        Ok(HostSession {
            id,
            account_id: account,
            kind: kind.to_owned(),
            name: name.to_owned(),
            passkey_id: None,
            created_at: now,
            last_seen: now,
        })
    }

    /// Returns the account and session a token hash belongs to, when live.
    pub async fn authenticate(
        &self,
        token_hash: &[u8; 32],
    ) -> Result<Option<(HostAccount, HostSession)>, HostError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let row = sqlx::query(
            "SELECT a.id, a.email, a.username, a.display_name, a.password_hash, a.is_operator, \
                    a.space_quota, a.status, a.email_verified, a.created_at, \
                    s.id AS session_id, s.created_at AS session_created_at, \
                    s.last_seen AS session_last_seen, s.kind AS session_kind, \
                    s.name AS session_name, s.passkey_id AS session_passkey_id \
             FROM sessions s JOIN accounts a ON a.id = s.account_id \
             WHERE s.token_hash = ? AND s.last_seen > ? AND s.created_at > ? \
             AND a.status = 'active'",
        )
        .bind(token_hash.as_slice())
        .bind(idle)
        .bind(aged)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let account = HostAccount::from_row(&row)?;
        let session = HostSession {
            id: row
                .try_get::<String, _>("session_id")?
                .parse()
                .map_err(|_| sqlx::Error::RowNotFound)?,
            account_id: account.id,
            kind: row.try_get("session_kind")?,
            name: row.try_get("session_name")?,
            passkey_id: row.try_get("session_passkey_id")?,
            created_at: row.try_get("session_created_at")?,
            last_seen: row.try_get("session_last_seen")?,
        };
        sqlx::query("UPDATE sessions SET last_seen = ? WHERE id = ? AND last_seen < ?")
            .bind(Timestamp::now().as_microseconds())
            .bind(session.id.to_string())
            .bind(Timestamp::now().as_microseconds() - 60_000_000)
            .execute(&self.pool)
            .await?;

        Ok(Some((account, session)))
    }

    /// Returns every live Session of one Account, oldest first.
    pub async fn sessions_for(&self, account: Id) -> Result<Vec<HostSession>, HostError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let rows = sqlx::query(
            "SELECT id, account_id, kind, name, passkey_id, created_at, last_seen \
             FROM sessions WHERE account_id = ? AND last_seen > ? AND created_at > ? \
             ORDER BY created_at, id",
        )
        .bind(account.to_string())
        .bind(idle)
        .bind(aged)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let id: String = row.try_get("id")?;
                Ok(HostSession {
                    id: id.parse().map_err(|_| sqlx::Error::RowNotFound)?,
                    account_id: account,
                    kind: row.try_get("kind")?,
                    name: row.try_get("name")?,
                    passkey_id: row.try_get("passkey_id")?,
                    created_at: row.try_get("created_at")?,
                    last_seen: row.try_get("last_seen")?,
                })
            })
            .collect()
    }

    /// Returns whether one host session still admits its account.
    pub async fn session_active(&self, session: Id) -> Result<bool, HostError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let live: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM sessions s JOIN accounts a ON a.id = s.account_id \
             WHERE s.id = ? AND s.last_seen > ? AND s.created_at > ? AND a.status = 'active'",
        )
        .bind(session.to_string())
        .bind(idle)
        .bind(aged)
        .fetch_optional(&self.pool)
        .await?;
        Ok(live.is_some())
    }

    /// Returns the live Account a Host Session admits to one active Space.
    pub async fn host_session_account(
        &self,
        space_id: Id,
        host_session_id: Id,
    ) -> Result<Option<Id>, HostError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let account: Option<String> = sqlx::query_scalar(
            "SELECT s.account_id FROM sessions s \
             JOIN accounts a ON a.id = s.account_id \
             JOIN spaces sp ON sp.id = ? \
             JOIN space_members m ON m.space_id = sp.id AND m.account_id = s.account_id \
             WHERE s.id = ? AND m.left_at IS NULL AND sp.status = 'active' \
               AND sp.deleted_at IS NULL AND s.last_seen > ? AND s.created_at > ? \
               AND a.status = 'active'",
        )
        .bind(space_id.to_string())
        .bind(host_session_id.to_string())
        .bind(idle)
        .bind(aged)
        .fetch_optional(&self.pool)
        .await?;
        account
            .map(|id| {
                id.parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))
            })
            .transpose()
    }

    /// Returns the host Account one live Space credential admits.
    ///
    /// The Space session, its root Session, and the Membership must all be live.
    /// This is the per-request check a delegated Space makes after its local
    /// session lookup, so leaving one Space cannot leave an old cookie usable
    /// there while the same root Session continues to work elsewhere.
    pub async fn space_session_account(
        &self,
        space_id: Id,
        host_session_id: Id,
    ) -> Result<Option<Id>, HostError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let account: Option<String> = sqlx::query_scalar(
            "SELECT ss.account_id FROM space_sessions ss \
             JOIN sessions s ON s.id = ss.host_session_id \
             JOIN accounts a ON a.id = s.account_id \
             JOIN spaces sp ON sp.id = ss.space_id \
             JOIN space_members m ON m.space_id = ss.space_id AND m.account_id = ss.account_id \
             WHERE ss.space_id = ? AND ss.host_session_id = ? \
               AND ss.account_id = s.account_id \
               AND m.left_at IS NULL AND sp.status = 'active' AND sp.deleted_at IS NULL \
               AND s.last_seen > ? AND s.created_at > ? AND a.status = 'active'",
        )
        .bind(space_id.to_string())
        .bind(host_session_id.to_string())
        .bind(idle)
        .bind(aged)
        .fetch_optional(&self.pool)
        .await?;
        account
            .map(|id| {
                id.parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))
            })
            .transpose()
    }

    /// Returns every live Subdomain credential with its Account and Host Session.
    /// A root Session whose Space credential ended is deliberately absent.
    pub async fn live_space_sessions(&self, space_id: Id) -> Result<Vec<(Id, Id)>, HostError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let rows = sqlx::query(
            "SELECT ss.account_id, ss.host_session_id FROM space_sessions ss \
             JOIN sessions s ON s.id = ss.host_session_id AND s.account_id = ss.account_id \
             JOIN accounts a ON a.id = s.account_id \
             JOIN spaces sp ON sp.id = ss.space_id \
             JOIN space_members m ON m.space_id = ss.space_id AND m.account_id = ss.account_id \
             WHERE ss.space_id = ? AND m.left_at IS NULL AND sp.status = 'active' \
               AND sp.deleted_at IS NULL AND s.last_seen > ? AND s.created_at > ? \
               AND a.status = 'active'",
        )
        .bind(space_id.to_string())
        .bind(idle)
        .bind(aged)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let account: String = row.try_get("account_id")?;
                let session: String = row.try_get("host_session_id")?;
                Ok((
                    account
                        .parse()
                        .map_err(|_| HostError::Invalid("bad account id".to_owned()))?,
                    session
                        .parse()
                        .map_err(|_| HostError::Invalid("bad session id".to_owned()))?,
                ))
            })
            .collect()
    }

    /// Returns live Space credential Host Session ids for one Account in one Space.
    pub async fn live_space_sessions_for_account(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<Vec<Id>, HostError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT ss.host_session_id FROM space_sessions ss \
             JOIN sessions s ON s.id = ss.host_session_id AND s.account_id = ss.account_id \
             JOIN accounts a ON a.id = s.account_id \
             JOIN spaces sp ON sp.id = ss.space_id \
             JOIN space_members m ON m.space_id = ss.space_id AND m.account_id = ss.account_id \
             WHERE ss.space_id = ? AND ss.account_id = ? AND m.left_at IS NULL \
               AND sp.status = 'active' AND sp.deleted_at IS NULL \
               AND s.last_seen > ? AND s.created_at > ? AND a.status = 'active'",
        )
        .bind(space_id.to_string())
        .bind(account_id.to_string())
        .bind(idle)
        .bind(aged)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|id| {
                id.parse()
                    .map_err(|_| HostError::Invalid("bad session id".to_owned()))
            })
            .collect()
    }

    /// Returns whether one Account still has a current Membership row,
    /// including a frozen Account whose Membership is otherwise inactive.
    pub async fn space_member_present(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<bool, HostError> {
        let present: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM space_members WHERE space_id = ? AND account_id = ? AND left_at IS NULL",
        )
        .bind(space_id.to_string())
        .bind(account_id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        Ok(present.is_some())
    }

    /// Returns whether one Account still belongs to one active Space.
    pub async fn space_member_active(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<bool, HostError> {
        let active: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM spaces sp JOIN space_members m ON m.space_id = sp.id \
             JOIN accounts a ON a.id = m.account_id AND a.status = 'active' \
             WHERE sp.id = ? AND m.account_id = ? AND m.left_at IS NULL \
               AND sp.status = 'active' AND sp.deleted_at IS NULL",
        )
        .bind(space_id.to_string())
        .bind(account_id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        Ok(active.is_some())
    }

    /// Indexed O(1) active-Member check by `(space_id, subject)`.
    pub async fn member_active_by_subject(
        &self,
        space_id: Id,
        subject: &str,
    ) -> Result<Option<bool>, HostError> {
        let active: Option<i64> = sqlx::query_scalar(
            "SELECT (m.left_at IS NULL AND a.status = 'active' \
                     AND sp.status = 'active' AND sp.deleted_at IS NULL) \
             FROM space_members m \
             JOIN spaces sp ON sp.id = m.space_id \
             JOIN accounts a ON a.id = m.account_id \
             WHERE m.space_id = ? AND m.subject = ? \
             LIMIT 1",
        )
        .bind(space_id.to_string())
        .bind(subject)
        .fetch_optional(&self.pool)
        .await?;
        Ok(active.map(|flag| flag != 0))
    }

    /// Indexed O(1) active-Member Account lookup by `(space_id, subject)`.
    pub async fn account_by_space_subject(
        &self,
        space_id: Id,
        subject: &str,
    ) -> Result<Option<Id>, HostError> {
        let row: Option<String> = sqlx::query_scalar(
            "SELECT account_id FROM space_members \
             WHERE space_id = ? AND subject = ? AND left_at IS NULL \
             LIMIT 1",
        )
        .bind(space_id.to_string())
        .bind(subject)
        .fetch_optional(&self.pool)
        .await?;
        row.map(|id| {
            id.parse()
                .map_err(|_| HostError::Invalid("bad account id".to_owned()))
        })
        .transpose()
    }

    /// Indexed batch lookup of `(subject -> account_id)` for one Space.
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
        let space_str = space_id.to_string();
        let mut found = HashMap::with_capacity(unique.len());
        for chunk in unique.chunks(500) {
            let mut builder = sqlx::QueryBuilder::new(
                "SELECT subject, account_id FROM space_members WHERE space_id = ",
            );
            builder.push_bind(&space_str);
            builder.push(" AND subject IN (");
            let mut separated = builder.separated(", ");
            for subject in chunk {
                separated.push_bind(*subject);
            }
            separated.push_unseparated(")");
            let rows = builder.build().fetch_all(&self.pool).await?;
            for row in rows {
                let subject: String = row.try_get("subject")?;
                let account_id: String = row.try_get("account_id")?;
                let id = account_id
                    .parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))?;
                found.insert(subject, id);
            }
        }
        Ok(found)
    }

    /// Indexed O(1) lookup of active `(space_id, account_id)` rows matching `subject`.
    pub async fn spaces_by_subject(&self, subject: &str) -> Result<Vec<(Id, Id)>, HostError> {
        let rows: Vec<(String, String)> = sqlx::query_as(
            "SELECT m.space_id, m.account_id \
             FROM space_members m \
             JOIN spaces s ON s.id = m.space_id \
             WHERE m.subject = ? AND m.left_at IS NULL \
               AND s.status = 'active' AND s.deleted_at IS NULL",
        )
        .bind(subject)
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(space, account)| {
                Ok((
                    space
                        .parse()
                        .map_err(|_| HostError::Invalid("bad Space id".to_owned()))?,
                    account
                        .parse()
                        .map_err(|_| HostError::Invalid("bad account id".to_owned()))?,
                ))
            })
            .collect()
    }

    /// Returns `space_members.account_id` rows for one Space whose `subject` is `NULL`.
    pub async fn unbackfilled_space_member_accounts(
        &self,
        space_id: Id,
    ) -> Result<Vec<Id>, HostError> {
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT account_id FROM space_members \
             WHERE space_id = ? AND subject IS NULL \
             ORDER BY account_id",
        )
        .bind(space_id.to_string())
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|id| {
                id.parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))
            })
            .collect()
    }

    /// Returns active Space ids that still have at least one `space_members` row with `subject IS NULL`.
    pub async fn spaces_with_unbackfilled_subjects(&self) -> Result<Vec<Id>, HostError> {
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT m.space_id \
             FROM space_members m \
             JOIN spaces s ON s.id = m.space_id \
             WHERE m.subject IS NULL AND s.status = 'active' AND s.deleted_at IS NULL",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|id| {
                id.parse()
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
        let space_str = space_id.to_string();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let mut updated = 0usize;
        for (account_id, subject) in subjects {
            let res = sqlx::query(
                "UPDATE space_members SET subject = ? \
                 WHERE space_id = ? AND account_id = ? AND subject IS NULL",
            )
            .bind(subject)
            .bind(&space_str)
            .bind(account_id.to_string())
            .execute(&mut *transaction)
            .await?;
            updated += usize::try_from(res.rows_affected()).unwrap_or(0);
        }
        transaction.commit().await?;
        Ok(updated)
    }

    /// Returns the generation of a leave whose cleanup is still pending.
    pub async fn pending_member_cleanup_generation(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<Option<i64>, HostError> {
        sqlx::query_scalar(
            "SELECT left_at FROM space_members \
             WHERE space_id = ? AND account_id = ? \
               AND left_at IS NOT NULL AND cleanup_completed_at IS NULL",
        )
        .bind(space_id.to_string())
        .bind(account_id.to_string())
        .fetch_optional(&self.pool)
        .await
        .map_err(Into::into)
    }

    /// Returns whether a Membership row exists, including one already left.
    pub async fn space_membership_exists(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<bool, HostError> {
        let exists: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM space_members WHERE space_id = ? AND account_id = ?")
                .bind(space_id.to_string())
                .bind(account_id.to_string())
                .fetch_optional(&self.pool)
                .await?;
        Ok(exists.is_some())
    }

    /// Ends one host session and every Space credential it issued.
    pub async fn revoke_session(
        &self,
        session: Id,
    ) -> Result<Option<SessionRevocation>, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let connection = &mut *transaction;
        let result = async {
            let removed: Option<(String, String)> =
                sqlx::query_as("DELETE FROM sessions WHERE id = ? RETURNING id, account_id")
                    .bind(session.to_string())
                    .fetch_optional(&mut *connection)
                    .await?;
            let Some((session_id, account_id)) = removed else {
                return Ok(None);
            };
            let account = account_id
                .parse()
                .map_err(|_| HostError::Invalid("bad account id".to_owned()))?;
            let rows: Vec<(String, String)> = sqlx::query_as(
                "DELETE FROM space_sessions WHERE host_session_id = ? \
                 RETURNING space_id, host_session_id",
            )
            .bind(session.to_string())
            .fetch_all(&mut *connection)
            .await?;
            let credentials = parse_revocation_credentials(rows)?;
            Ok(Some(SessionRevocation {
                account_id: account,
                sessions: vec![
                    session_id
                        .parse()
                        .map_err(|_| HostError::Invalid("bad session id".to_owned()))?,
                ],
                credentials,
            }))
        }
        .await;
        match result {
            Ok(answer) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    /// Revokes one Session only when its Account matches the caller.
    pub async fn revoke_session_for_account(
        &self,
        account: Id,
        session: Id,
    ) -> Result<Option<SessionRevocation>, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let connection = &mut *transaction;
        let result = async {
            let removed: Option<String> = sqlx::query_scalar(
                "DELETE FROM sessions WHERE id = ? AND account_id = ? RETURNING id",
            )
            .bind(session.to_string())
            .bind(account.to_string())
            .fetch_optional(&mut *connection)
            .await?;
            if removed.is_none() {
                return Ok(None);
            }
            let rows: Vec<(String, String)> = sqlx::query_as(
                "DELETE FROM space_sessions WHERE host_session_id = ? \
                 RETURNING space_id, host_session_id",
            )
            .bind(session.to_string())
            .fetch_all(&mut *connection)
            .await?;
            let credentials = parse_revocation_credentials(rows)?;
            Ok(Some(SessionRevocation {
                account_id: account,
                sessions: vec![session],
                credentials,
            }))
        }
        .await;
        match result {
            Ok(answer) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    /// Records use of one live host session, at most once a minute.
    pub async fn touch_session(&self, session: Id) -> Result<(), HostError> {
        let now = Timestamp::now().as_microseconds();
        sqlx::query("UPDATE sessions SET last_seen = ? WHERE id = ? AND last_seen < ?")
            .bind(now)
            .bind(session.to_string())
            .bind(now.saturating_sub(60_000_000))
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Ends every host session of one account.
    pub async fn revoke_all(&self, account: Id) -> Result<(), HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        sqlx::query("DELETE FROM sessions WHERE account_id = ?")
            .bind(account.to_string())
            .execute(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM space_sessions WHERE account_id = ?")
            .bind(account.to_string())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Ends every session of an account when the caller still holds one, and
    /// returns exactly the identifiers this transaction removed.
    pub async fn revoke_all_for_caller(
        &self,
        account: Id,
        caller: Id,
    ) -> Result<Option<SessionRevocation>, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let connection = &mut *transaction;
        let result = async {
            let now = Timestamp::now().as_microseconds();
            let (idle, age) = liveness_cutoffs(now);
            let live: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM sessions \
                 WHERE id = ? AND account_id = ? AND last_seen > ? AND created_at > ?",
            )
            .bind(caller.to_string())
            .bind(account.to_string())
            .bind(idle)
            .bind(age)
            .fetch_optional(&mut *connection)
            .await?;
            if live.is_none() {
                return Ok(None);
            }
            let removed: Vec<String> =
                sqlx::query_scalar("DELETE FROM sessions WHERE account_id = ? RETURNING id")
                    .bind(account.to_string())
                    .fetch_all(&mut *connection)
                    .await?;
            let sessions = removed
                .into_iter()
                .map(|id| {
                    id.parse()
                        .map_err(|_| HostError::Invalid("bad session id".to_owned()))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let rows: Vec<(String, String)> = sqlx::query_as(
                "DELETE FROM space_sessions WHERE account_id = ? \
                 RETURNING space_id, host_session_id",
            )
            .bind(account.to_string())
            .fetch_all(&mut *connection)
            .await?;
            let credentials = parse_revocation_credentials(rows)?;
            Ok(Some(SessionRevocation {
                account_id: account,
                sessions,
                credentials,
            }))
        }
        .await;
        match result {
            Ok(revoked) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(revoked)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    /// Returns one Account's stored password hash.
    pub async fn account_password_hash(&self, account: Id) -> Result<Option<String>, HostError> {
        sqlx::query_scalar("SELECT password_hash FROM accounts WHERE id = ?")
            .bind(account.to_string())
            .fetch_optional(&self.pool)
            .await
            .map_err(Into::into)
    }

    /// Replaces a password hash only if it still matches the expected value,
    /// and revokes every Session except the caller.
    pub async fn set_password_and_revoke(
        &self,
        account: Id,
        caller: Id,
        expected_old_hash: &str,
        new_password_hash: &str,
    ) -> Result<Option<SessionRevocation>, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let connection = &mut *transaction;
        let result = async {
            let now = Timestamp::now().as_microseconds();
            let (idle, aged) = liveness_cutoffs(now);
            let caller_live: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM sessions s JOIN accounts a ON a.id = s.account_id \
                 WHERE s.id = ? AND s.account_id = ? AND a.status = 'active' \
                 AND s.last_seen > ? AND s.created_at > ?",
            )
            .bind(caller.to_string())
            .bind(account.to_string())
            .bind(idle)
            .bind(aged)
            .fetch_optional(&mut *connection)
            .await?;
            if caller_live.is_none() {
                return Err(HostError::Invalid(
                    "the session is no longer active".to_owned(),
                ));
            }
            let updated = sqlx::query(
                "UPDATE accounts SET password_hash = ? WHERE id = ? AND password_hash = ?",
            )
            .bind(new_password_hash)
            .bind(account.to_string())
            .bind(expected_old_hash)
            .execute(&mut *connection)
            .await?;
            if updated.rows_affected() == 0 {
                return Ok(None);
            }
            let removed: Vec<String> = sqlx::query_scalar(
                "DELETE FROM sessions WHERE account_id = ? AND id <> ? RETURNING id",
            )
            .bind(account.to_string())
            .bind(caller.to_string())
            .fetch_all(&mut *connection)
            .await?;
            let sessions = removed
                .into_iter()
                .map(|id| {
                    id.parse()
                        .map_err(|_| HostError::Invalid("bad session id".to_owned()))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let rows: Vec<(String, String)> = sqlx::query_as(
                "DELETE FROM space_sessions \
                 WHERE account_id = ? AND host_session_id <> ? \
                 RETURNING space_id, host_session_id",
            )
            .bind(account.to_string())
            .bind(caller.to_string())
            .fetch_all(&mut *connection)
            .await?;
            let credentials = parse_revocation_credentials(rows)?;
            Ok(Some(SessionRevocation {
                account_id: account,
                sessions,
                credentials,
            }))
        }
        .await;
        match result {
            Ok(answer) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    /// Replaces an unverified Account's email and ends every other Session.
    ///
    /// `None` means the stored row was already verified or gone, so nothing
    /// changed.
    pub async fn change_email(
        &self,
        account: Id,
        caller: Id,
        email: &str,
    ) -> Result<Option<(EmailChange, SessionRevocation)>, HostError> {
        self.replace_email_and_revoke(account, caller, email, None)
            .await
    }

    /// Spends one `email-change:<account>` Email code and replaces the email in
    /// the same transaction. One accepted code verifies the new address.
    pub async fn change_email_with_code(
        &self,
        account: Id,
        caller: Id,
        email: &str,
        code: &str,
    ) -> Result<Option<(EmailChange, SessionRevocation)>, HostError> {
        self.replace_email_and_revoke(account, caller, email, Some(code))
            .await
    }

    /// Replaces one Account's email and ends every Session except the caller in
    /// one write transaction, spending `code` first when the change needs proof.
    async fn replace_email_and_revoke(
        &self,
        account: Id,
        caller: Id,
        email: &str,
        code: Option<&str>,
    ) -> Result<Option<(EmailChange, SessionRevocation)>, HostError> {
        let email = normalize_email(email)?;
        let now = Timestamp::now().as_microseconds();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let result = async {
            let (idle, aged) = liveness_cutoffs(now);
            let caller_live: Option<i64> = sqlx::query_scalar(
                "SELECT 1 FROM sessions s JOIN accounts a ON a.id = s.account_id \
                 WHERE s.id = ? AND s.account_id = ? AND a.status = 'active' \
                 AND s.last_seen > ? AND s.created_at > ?",
            )
            .bind(caller.to_string())
            .bind(account.to_string())
            .bind(idle)
            .bind(aged)
            .fetch_optional(&mut *transaction)
            .await?;
            if caller_live.is_none() {
                return Err(HostError::Invalid(
                    "the session is no longer active".to_owned(),
                ));
            }
            if let Some(code) = code {
                let purpose = email_change_code_purpose(account);
                if !verify_code_tx(&mut transaction, &purpose, &email, code, now).await? {
                    return Ok(None);
                }
            }
            let previous: Option<(Option<String>, i64)> =
                sqlx::query_as("SELECT email, email_verified FROM accounts WHERE id = ?")
                    .bind(account.to_string())
                    .fetch_optional(&mut *transaction)
                    .await?;
            let Some((previous_email, previous_verified)) = previous else {
                return Ok(None);
            };
            // The code proves the new address, so that path always verifies.
            // A proof-free change applies only to a row that is still
            // unverified, decided under this transaction's write lock.
            let statement = if code.is_some() {
                "UPDATE accounts SET email = ?, email_verified = 1 WHERE id = ?"
            } else {
                "UPDATE accounts SET email = ? WHERE id = ? AND email_verified = 0"
            };
            let changed = sqlx::query(statement)
                .bind(&email)
                .bind(account.to_string())
                .execute(&mut *transaction)
                .await;
            match changed {
                Ok(changed) if changed.rows_affected() == 1 => {}
                Ok(_) => return Ok(None),
                Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                    return Err(HostError::EmailTaken);
                }
                Err(error) => return Err(error.into()),
            }
            sqlx::query("DELETE FROM email_codes WHERE email = ? OR email = ?")
                .bind(previous_email.as_deref().unwrap_or_default())
                .bind(&email)
                .execute(&mut *transaction)
                .await?;
            let row = sqlx::query(accounts_query("WHERE id = ?"))
                .bind(account.to_string())
                .fetch_one(&mut *transaction)
                .await?;
            let updated = HostAccount::from_row(&row)?;
            let removed: Vec<String> = sqlx::query_scalar(
                "DELETE FROM sessions WHERE account_id = ? AND id <> ? RETURNING id",
            )
            .bind(account.to_string())
            .bind(caller.to_string())
            .fetch_all(&mut *transaction)
            .await?;
            let sessions = removed
                .into_iter()
                .map(|id| {
                    id.parse()
                        .map_err(|_| HostError::Invalid("bad session id".to_owned()))
                })
                .collect::<Result<Vec<_>, _>>()?;
            let rows: Vec<(String, String)> = sqlx::query_as(
                "DELETE FROM space_sessions \
                 WHERE account_id = ? AND host_session_id <> ? \
                 RETURNING space_id, host_session_id",
            )
            .bind(account.to_string())
            .bind(caller.to_string())
            .fetch_all(&mut *transaction)
            .await?;
            let credentials = parse_revocation_credentials(rows)?;
            Ok(Some((
                EmailChange {
                    account: updated,
                    previous_email: previous_email.unwrap_or_default(),
                    previous_verified: previous_verified == 1,
                },
                SessionRevocation {
                    account_id: account,
                    sessions,
                    credentials,
                },
            )))
        }
        .await;
        match result {
            Ok(answer) => {
                transaction.commit().await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    /// Replaces a password and clears every Session, Space credential, and
    /// handoff of the Account in one transaction.
    pub async fn recover_password_offline(
        &self,
        account: Id,
        password_hash: &str,
    ) -> Result<Option<OfflineRecovery>, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let result = async {
            let updated = sqlx::query("UPDATE accounts SET password_hash = ? WHERE id = ?")
                .bind(password_hash)
                .bind(account.to_string())
                .execute(&mut *transaction)
                .await?;
            if updated.rows_affected() == 0 {
                return Ok(None);
            }
            let (revoked, revoked_handoffs, _) =
                clear_offline_credentials(&mut transaction, account, false).await?;
            Ok(Some(OfflineRecovery {
                account_id: account,
                removed_authenticator: false,
                revoked,
                revoked_handoffs,
            }))
        }
        .await;
        match result {
            Ok(answer) => {
                transaction.commit().await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    /// Removes an Authenticator and clears every Session, Space credential,
    /// and handoff of the Account in one transaction.
    pub async fn recover_authenticator_offline(
        &self,
        account: Id,
    ) -> Result<Option<OfflineRecovery>, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let result = async {
            let exists: Option<i64> = sqlx::query_scalar("SELECT 1 FROM accounts WHERE id = ?")
                .bind(account.to_string())
                .fetch_optional(&mut *transaction)
                .await?;
            if exists.is_none() {
                return Ok(None);
            }
            let (revoked, revoked_handoffs, removed_authenticator) =
                clear_offline_credentials(&mut transaction, account, true).await?;
            Ok(Some(OfflineRecovery {
                account_id: account,
                removed_authenticator,
                revoked,
                revoked_handoffs,
            }))
        }
        .await;
        match result {
            Ok(answer) => {
                transaction.commit().await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    /// Returns the active or disabled Spaces one Account belongs to, newest
    /// first. The Owner remains a member of Spaces created before Memberships
    /// were stored explicitly.
    pub async fn spaces_for_account(&self, account: Id) -> Result<Vec<HostSpace>, HostError> {
        let rows = sqlx::query(
            "SELECT s.id, s.address, s.name, s.owner_account_id, s.status, s.created_at, \
                    s.deleted_at, s.directory_synced_seq FROM spaces s \
             WHERE s.deleted_at IS NULL AND s.status IN ('active', 'disabled') AND \
                   (s.owner_account_id = ? OR EXISTS (\
                         SELECT 1 FROM space_members m \
                         WHERE m.space_id = s.id AND m.account_id = ? AND m.left_at IS NULL)) \
             ORDER BY s.created_at DESC, s.rowid DESC",
        )
        .bind(account.to_string())
        .bind(account.to_string())
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(HostSpace::from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Marks a non-Owner Membership left and revokes only this Space's
    /// credentials. The root Sessions stay live for every other Space.
    ///
    /// `BEGIN IMMEDIATE` makes the Owner check, the left marker, and the
    /// credential deletion one decision. A concurrent second leave sees the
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
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let result =
            Self::depart_space_member_in(&mut transaction, space_id, account_id, self_leave).await;
        match result {
            Ok(leave) => {
                transaction.commit().await?;
                Ok(leave)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    async fn depart_space_member_in(
        connection: &mut sqlx::SqliteConnection,
        space_id: Id,
        account_id: Id,
        self_leave: bool,
    ) -> Result<SpaceLeave, HostError> {
        let row = sqlx::query(spaces_query("WHERE id = ?"))
            .bind(space_id.to_string())
            .fetch_optional(&mut *connection)
            .await?
            .ok_or(HostError::SpaceNotFound)?;
        let space = HostSpace::from_row(&row)?;
        if space.deleted_at.is_some() || !matches!(space.status.as_str(), "active" | "disabled") {
            return Err(HostError::SpaceNotFound);
        }
        if space.owner_account_id == account_id {
            return Err(HostError::SpaceOwnerCannotLeave);
        }
        let membership: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
            "SELECT left_at, cleanup_completed_at FROM space_members \
             WHERE space_id = ? AND account_id = ?",
        )
        .bind(space_id.to_string())
        .bind(account_id.to_string())
        .fetch_optional(&mut *connection)
        .await?;
        let Some((left_at, cleanup_completed_at)) = membership else {
            return Err(HostError::SpaceNotFound);
        };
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
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT host_session_id FROM space_sessions WHERE space_id = ? AND account_id = ?",
        )
        .bind(space_id.to_string())
        .bind(account_id.to_string())
        .fetch_all(&mut *connection)
        .await?;
        let mut host_sessions = Vec::with_capacity(rows.len());
        for id in rows {
            host_sessions.push(
                id.parse()
                    .map_err(|_| HostError::Invalid("bad session id".to_owned()))?,
            );
        }
        sqlx::query(
            "UPDATE space_members SET left_at = ? \
             WHERE space_id = ? AND account_id = ? AND left_at IS NULL",
        )
        .bind(now)
        .bind(space_id.to_string())
        .bind(account_id.to_string())
        .execute(&mut *connection)
        .await?;
        sqlx::query("DELETE FROM space_sessions WHERE space_id = ? AND account_id = ?")
            .bind(space_id.to_string())
            .bind(account_id.to_string())
            .execute(&mut *connection)
            .await?;
        // A handoff made before the leave must not become usable again if
        // the Account is invited back later.
        sqlx::query("DELETE FROM handoffs WHERE space_id = ? AND account_id = ?")
            .bind(space_id.to_string())
            .bind(account_id.to_string())
            .execute(&mut *connection)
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
        sqlx::query(
            "UPDATE space_members SET cleanup_completed_at = ? \
             WHERE space_id = ? AND account_id = ? AND left_at IS NOT NULL",
        )
        .bind(Timestamp::now().as_microseconds())
        .bind(space_id.to_string())
        .bind(account_id.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Returns the Members whose Space-side cleanup is still pending, with the
    /// Membership generation each leave closed.
    pub async fn pending_space_member_cleanups(
        &self,
        space_id: Id,
    ) -> Result<Vec<(Id, i64)>, HostError> {
        let rows = sqlx::query_as::<_, (String, i64)>(
            "SELECT account_id, left_at FROM space_members \
             WHERE space_id = ? AND left_at IS NOT NULL AND cleanup_completed_at IS NULL \
             ORDER BY left_at, account_id",
        )
        .bind(space_id.to_string())
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|(account, generation)| {
                Ok((
                    account
                        .parse()
                        .map_err(|_| HostError::Invalid("bad account id".to_owned()))?,
                    generation,
                ))
            })
            .collect()
    }

    /// Returns the active Spaces that still owe a Member cleanup.
    pub async fn spaces_with_pending_member_cleanups(&self) -> Result<Vec<Id>, HostError> {
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT DISTINCT m.space_id FROM space_members m \
             JOIN spaces sp ON sp.id = m.space_id \
             WHERE m.left_at IS NOT NULL AND m.cleanup_completed_at IS NULL \
               AND sp.status = 'active' AND sp.deleted_at IS NULL",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|id| {
                id.parse()
                    .map_err(|_| HostError::Invalid("bad Space id".to_owned()))
            })
            .collect()
    }

    /// Returns the Spaces one account owns, newest first.
    pub async fn spaces_for_owner(&self, account: Id) -> Result<Vec<HostSpace>, HostError> {
        let rows = sqlx::query(spaces_query(
            "WHERE owner_account_id = ? AND deleted_at IS NULL \
             AND status IN ('active', 'disabled') ORDER BY created_at DESC",
        ))
        .bind(account.to_string())
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(HostSpace::from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Returns the role one Account holds in one Space, if any.
    pub async fn space_membership(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<Option<String>, HostError> {
        let mut connection = self.pool.acquire().await?;
        space_membership_in(&mut connection, space_id, account_id).await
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
        // Fast read-only diff check so steady-state syncs perform zero writes
        // and avoid acquiring a SQLite write lock.
        let mut conn = self.pool.acquire().await?;
        if !self
            .space_directory_needs_write(
                &mut conn,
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
        drop(conn);
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        self.apply_space_directory_in(
            &mut transaction,
            space_id,
            owner,
            roles,
            operator_owner,
            synced_seq,
        )
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    async fn space_directory_needs_write(
        &self,
        connection: &mut sqlx::SqliteConnection,
        space_id: Id,
        owner: Id,
        roles: &[(Id, &str)],
        operator_owner: Option<Id>,
        synced_seq: Option<Seq>,
    ) -> Result<bool, HostError> {
        if let Some(operator_owner) = operator_owner {
            let operator_str = operator_owner.to_string();
            let current_operators: Vec<String> =
                sqlx::query_scalar("SELECT id FROM accounts WHERE is_operator = 1")
                    .fetch_all(&mut *connection)
                    .await?;
            if current_operators.len() != 1 || current_operators[0] != operator_str {
                return Ok(true);
            }
        }
        let space_str = space_id.to_string();
        let owner_str = owner.to_string();
        let current_space: Option<(String, Option<i64>)> = sqlx::query_as(
            "SELECT owner_account_id, directory_synced_seq FROM spaces WHERE id = ?",
        )
        .bind(&space_str)
        .fetch_optional(&mut *connection)
        .await?;
        let target_seq = synced_seq.filter(|seq| *seq > Seq::ZERO).map(Seq::as_i64);
        if let Some((existing_owner, existing_seq)) = current_space {
            if existing_owner != owner_str {
                return Ok(true);
            }
            if target_seq.is_some_and(|seq| existing_seq.is_none_or(|cur| seq > cur)) {
                return Ok(true);
            }
        }
        let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT account_id, role, subject FROM space_members WHERE space_id = ?",
        )
        .bind(&space_str)
        .fetch_all(&mut *connection)
        .await?;
        let current_members: HashMap<String, (String, Option<String>)> = rows
            .into_iter()
            .map(|(account_id, role, subject)| (account_id, (role, subject)))
            .collect();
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
        connection: &mut sqlx::SqliteConnection,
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
            let current_operators: Vec<String> =
                sqlx::query_scalar("SELECT id FROM accounts WHERE is_operator = 1")
                    .fetch_all(&mut *connection)
                    .await?;
            let already_exact =
                current_operators.len() == 1 && current_operators[0] == operator_str;
            if !already_exact {
                if current_operators.iter().any(|id| id != &operator_str) {
                    sqlx::query(
                        "UPDATE accounts SET is_operator = 0 WHERE is_operator = 1 AND id <> ?",
                    )
                    .bind(&operator_str)
                    .execute(&mut *connection)
                    .await?;
                }
                if !current_operators.iter().any(|id| id == &operator_str) {
                    sqlx::query("UPDATE accounts SET is_operator = 1 WHERE id = ?")
                        .bind(&operator_str)
                        .execute(&mut *connection)
                        .await?;
                }
            }
        }
        let space_str = space_id.to_string();
        let owner_str = owner.to_string();
        let current_space: Option<(String, Option<i64>)> = sqlx::query_as(
            "SELECT owner_account_id, directory_synced_seq FROM spaces WHERE id = ?",
        )
        .bind(&space_str)
        .fetch_optional(&mut *connection)
        .await?;
        let target_seq = synced_seq.filter(|seq| *seq > Seq::ZERO).map(Seq::as_i64);
        if let Some((existing_owner, existing_seq)) = current_space {
            let owner_changed = existing_owner != owner_str;
            let advance_seq = target_seq.filter(|seq| existing_seq.is_none_or(|cur| *seq > cur));
            match (owner_changed, advance_seq) {
                (true, Some(seq)) => {
                    sqlx::query(
                        "UPDATE spaces SET owner_account_id = ?, directory_synced_seq = ? WHERE id = ?",
                    )
                    .bind(&owner_str)
                    .bind(seq)
                    .bind(&space_str)
                    .execute(&mut *connection)
                    .await?;
                }
                (true, None) => {
                    sqlx::query("UPDATE spaces SET owner_account_id = ? WHERE id = ?")
                        .bind(&owner_str)
                        .bind(&space_str)
                        .execute(&mut *connection)
                        .await?;
                }
                (false, Some(seq)) => {
                    sqlx::query("UPDATE spaces SET directory_synced_seq = ? WHERE id = ?")
                        .bind(seq)
                        .bind(&space_str)
                        .execute(&mut *connection)
                        .await?;
                }
                (false, None) => {}
            }
        }
        let rows: Vec<(String, String, Option<String>)> = sqlx::query_as(
            "SELECT account_id, role, subject FROM space_members WHERE space_id = ?",
        )
        .bind(&space_str)
        .fetch_all(&mut *connection)
        .await?;
        let current_members: HashMap<String, (String, Option<String>)> = rows
            .into_iter()
            .map(|(account_id, role, subject)| (account_id, (role, subject)))
            .collect();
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
            sqlx::query(
                "INSERT INTO space_members (space_id, account_id, role, created_at, subject) \
                 VALUES (?, ?, ?, ?, ?) ON CONFLICT(space_id, account_id) \
                 DO UPDATE SET role = excluded.role, \
                               subject = COALESCE(excluded.subject, space_members.subject)",
            )
            .bind(&space_str)
            .bind(&account_str)
            .bind(*role)
            .bind(now)
            .bind(subject.as_deref())
            .execute(&mut *connection)
            .await?;
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    async fn sync_and_depart_space_member_locked(
        &self,
        space_id: Id,
        owner: Id,
        roles: &[(Id, &str)],
        operator_owner: Option<Id>,
        synced_seq: Option<Seq>,
        caller_id: Option<Id>,
        target_id: Id,
        self_leave: bool,
    ) -> Result<super::DepartLockedOutcome, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let result = async {
            self.apply_space_directory_in(
                &mut transaction,
                space_id,
                owner,
                roles,
                operator_owner,
                synced_seq,
            )
            .await?;
            let row = sqlx::query(spaces_query("WHERE id = ?"))
                .bind(space_id.to_string())
                .fetch_optional(&mut *transaction)
                .await?
                .ok_or(HostError::SpaceNotFound)?;
            let space = HostSpace::from_row(&row)?;
            if space.deleted_at.is_some() || !matches!(space.status.as_str(), "active" | "disabled")
            {
                return Err(HostError::SpaceNotFound);
            }
            if space.owner_account_id == target_id {
                return Ok(super::DepartLockedOutcome::TargetIsOwner);
            }
            if !self_leave {
                let caller_role = match caller_id {
                    Some(caller) => Self::space_role_in(&mut transaction, space_id, caller).await?,
                    None => None,
                };
                match caller_role.as_deref() {
                    Some("owner") => {}
                    Some("admin") => {
                        let target_role =
                            Self::space_role_in(&mut transaction, space_id, target_id).await?;
                        if target_role.as_deref().is_some_and(|role| role != "member") {
                            return Ok(super::DepartLockedOutcome::AdminCannotRemoveRole);
                        }
                    }
                    _ => return Ok(super::DepartLockedOutcome::CallerNotAuthorized),
                }
            }
            let leave =
                Self::depart_space_member_in(&mut transaction, space_id, target_id, self_leave)
                    .await?;
            Ok(super::DepartLockedOutcome::Departed(leave))
        }
        .await;
        match result {
            Ok(outcome) => {
                transaction.commit().await?;
                Ok(outcome)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    async fn space_role_in(
        connection: &mut sqlx::SqliteConnection,
        space_id: Id,
        account_id: Id,
    ) -> Result<Option<String>, HostError> {
        let role: Option<Option<String>> = sqlx::query_scalar(
            "SELECT CASE WHEN s.owner_account_id = ? THEN 'owner' ELSE m.role END \
             FROM spaces s LEFT JOIN space_members m \
               ON m.space_id = s.id AND m.account_id = ? AND m.left_at IS NULL \
             WHERE s.id = ?",
        )
        .bind(account_id.to_string())
        .bind(account_id.to_string())
        .bind(space_id.to_string())
        .fetch_optional(&mut *connection)
        .await?;
        Ok(role.flatten())
    }

    /// Returns the cached role of one Account in one Space. The Owner row is
    /// authoritative when the explicit Membership row is absent.
    pub async fn space_role(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<Option<String>, HostError> {
        let mut connection = self.pool.acquire().await?;
        Self::space_role_in(&mut connection, space_id, account_id).await
    }

    /// Returns the active Members of one Space, Owner first. The Owner fallback
    /// keeps Spaces made before explicit Memberships readable.
    pub async fn space_members(&self, space_id: Id) -> Result<Vec<HostSpaceMember>, HostError> {
        let rows = sqlx::query(
            "WITH members AS (\
                 SELECT m.account_id, m.role, m.created_at AS joined_at, s.owner_account_id, \
                        m.subject \
                 FROM space_members m JOIN spaces s ON s.id = m.space_id \
                 WHERE m.space_id = ? AND m.left_at IS NULL \
                 UNION ALL \
                 SELECT s.owner_account_id, 'owner', s.created_at, s.owner_account_id, NULL \
                 FROM spaces s \
                 WHERE s.id = ? AND NOT EXISTS (\
                       SELECT 1 FROM space_members m \
                       WHERE m.space_id = s.id AND m.account_id = s.owner_account_id \
                         AND m.left_at IS NULL)) \
              SELECT members.account_id, a.email, a.username, a.display_name, members.role, \
                     members.joined_at, a.is_operator, \
                     EXISTS (\
                         SELECT 1 FROM authenticators auth \
                         WHERE auth.account_id = members.account_id AND auth.confirmed = 1\
                     ) AS has_authenticator, \
                     members.subject \
             FROM members JOIN accounts a ON a.id = members.account_id \
             ORDER BY CASE WHEN members.account_id = members.owner_account_id THEN 0 ELSE 1 END, \
                      members.joined_at, members.account_id",
        )
        .bind(space_id.to_string())
        .bind(space_id.to_string())
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(HostSpaceMember::from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Returns every Account that belongs to one Space, including the legacy
    /// Owner fallback when no explicit Membership row exists yet.
    pub async fn space_member_accounts(&self, space_id: Id) -> Result<Vec<Id>, HostError> {
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT account_id FROM space_members WHERE space_id = ? AND left_at IS NULL \
             UNION \
             SELECT owner_account_id FROM spaces WHERE id = ?",
        )
        .bind(space_id.to_string())
        .bind(space_id.to_string())
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|id| {
                id.parse()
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
        sqlx::query(
            "INSERT INTO space_members (space_id, account_id, role, created_at, subject) \
             VALUES (?, ?, ?, ?, ?) ON CONFLICT(space_id, account_id) DO UPDATE SET \
             subject = excluded.subject \
             WHERE space_members.subject IS NULL AND excluded.subject IS NOT NULL",
        )
        .bind(space_id.to_string())
        .bind(account_id.to_string())
        .bind(role)
        .bind(Timestamp::now().as_microseconds())
        .bind(subject.as_deref())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Creates one Space invitation and returns its bearer token once.
    pub async fn create_space_invitation(
        &self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&str>,
        max_uses: u32,
    ) -> Result<(String, HostSpaceInvitation), HostError> {
        let (token, invitation) = self
            .create_space_invitation_impl(created_by, space_id, ttl, label, max_uses, None)
            .await?;
        Ok((
            token.ok_or(HostError::Invitation("the invitation was not created"))?,
            invitation,
        ))
    }

    /// Creates one invitation for an explicit request id. A replay returns the
    /// stored row without its secret; without a request id every call is new.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_space_invitation_idempotent(
        &self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&str>,
        max_uses: u32,
        requested_id: Option<Id>,
        token_key: &[u8; 32],
    ) -> Result<(Option<String>, HostSpaceInvitation), HostError> {
        self.create_space_invitation_impl(
            created_by,
            space_id,
            ttl,
            label,
            max_uses,
            requested_id.map(|id| (id, token_key)),
        )
        .await
    }

    async fn create_space_invitation_impl(
        &self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&str>,
        max_uses: u32,
        request: Option<(Id, &[u8; 32])>,
    ) -> Result<(Option<String>, HostSpaceInvitation), HostError> {
        let label = normalize_invitation_label(label)?;
        let max_uses = super::validate_space_invitation_max_uses(max_uses)?;
        let now = Timestamp::now().as_microseconds();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let allowed: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM spaces s WHERE s.id = ? AND (s.owner_account_id = ? \
             OR EXISTS (SELECT 1 FROM space_members m WHERE m.space_id = s.id \
                   AND m.account_id = ? AND m.left_at IS NULL AND m.role IN ('owner', 'admin')))",
        )
        .bind(space_id.to_string())
        .bind(created_by.to_string())
        .bind(created_by.to_string())
        .fetch_optional(&mut *transaction)
        .await?;
        if allowed.is_none() {
            return Err(HostError::Invitation("the Space is no longer available"));
        }
        if let Some((requested_id, _)) = request {
            let existing = sqlx::query(space_invitations_query("WHERE id = ?"))
                .bind(requested_id.to_string())
                .fetch_optional(&mut *transaction)
                .await?;
            if let Some(row) = existing {
                let invitation = HostSpaceInvitation::from_row(&row)?;
                if invitation.space_id != space_id
                    || invitation.created_by != created_by
                    || invitation.label != label
                    || invitation.max_uses != max_uses
                {
                    return Err(HostError::Invitation(
                        "the request_id was used for a different invitation",
                    ));
                }
                transaction.commit().await?;
                return Ok((None, invitation));
            }
        }
        let (id, token) = match request {
            Some((requested_id, token_key)) => {
                let token = space_invitation_token(token_key, requested_id)?;
                (requested_id, Some(token))
            }
            None => (Id::new(), Some(random_token())),
        };
        let token_hash = hash_token(token.as_deref().unwrap_or_default());
        let expires_at = now
            .checked_add(i64::try_from(ttl.as_micros()).unwrap_or(i64::MAX))
            .ok_or_else(|| HostError::Invitation("the invitation lifetime is too long"))?;
        sqlx::query(
            "INSERT INTO space_invitations \
             (id, token_hash, space_id, created_by, created_at, expires_at, revoked_at, label, \
              max_uses, use_count) \
             VALUES (?, ?, ?, ?, ?, ?, NULL, ?, ?, 0)",
        )
        .bind(id.to_string())
        .bind(token_hash.as_slice())
        .bind(space_id.to_string())
        .bind(created_by.to_string())
        .bind(now)
        .bind(expires_at)
        .bind(label.as_deref())
        .bind(i64::from(max_uses))
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok((
            token,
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
            },
        ))
    }

    /// Returns one Space's invitation metadata, newest first. The bearer token
    /// and its hash never leave the database.
    pub async fn list_space_invitations(
        &self,
        space_id: Id,
    ) -> Result<Vec<HostSpaceInvitationSummary>, HostError> {
        let rows = sqlx::query(space_invitations_query(
            "WHERE space_id = ? ORDER BY created_at DESC, id",
        ))
        .bind(space_id.to_string())
        .fetch_all(&self.pool)
        .await?;
        let now = Timestamp::now().as_microseconds();
        rows.iter()
            .map(HostSpaceInvitation::from_row)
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
        let revoked = sqlx::query(
            "UPDATE space_invitations SET revoked_at = ? \
             WHERE id = ? AND space_id = ? AND used_at IS NULL AND revoked_at IS NULL",
        )
        .bind(Timestamp::now().as_microseconds())
        .bind(invitation_id.to_string())
        .bind(space_id.to_string())
        .execute(&self.pool)
        .await?;
        if revoked.rows_affected() != 0 {
            return Ok(true);
        }
        let exists: Option<i64> =
            sqlx::query_scalar("SELECT 1 FROM space_invitations WHERE id = ? AND space_id = ?")
                .bind(invitation_id.to_string())
                .bind(space_id.to_string())
                .fetch_optional(&self.pool)
                .await?;
        if exists.is_some() {
            Err(HostError::InvitationNotPending)
        } else {
            Ok(false)
        }
    }

    /// Returns one Space invitation without its bearer token, whether it is
    /// unused, used, or expired.
    pub async fn space_invitation(
        &self,
        token: &str,
    ) -> Result<Option<HostSpaceInvitation>, HostError> {
        let token_hash = hash_token(token);
        let row = sqlx::query(space_invitations_query("WHERE token_hash = ?"))
            .bind(token_hash.as_slice())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref()
            .map(HostSpaceInvitation::from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Returns one unused, unexpired invitation to an active Space without
    /// exposing its bearer token.
    pub async fn live_space_invitation(
        &self,
        token: &str,
    ) -> Result<Option<HostSpaceInvitation>, HostError> {
        let token_hash = hash_token(token);
        let now = Timestamp::now().as_microseconds();
        let row = sqlx::query(
            "SELECT i.id, i.space_id, i.created_by, i.created_at, i.expires_at, i.used_at, \
                      i.used_by, i.revoked_at, i.label, i.max_uses, i.use_count \
             FROM space_invitations i \
             JOIN spaces s ON s.id = i.space_id AND s.status = 'active' \
             WHERE i.token_hash = ? AND i.used_at IS NULL AND i.revoked_at IS NULL \
                   AND (i.max_uses = 0 OR i.use_count < i.max_uses) AND i.expires_at > ?",
        )
        .bind(token_hash.as_slice())
        .bind(now)
        .fetch_optional(&self.pool)
        .await?;
        row.as_ref()
            .map(HostSpaceInvitation::from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Returns the Account that consumed one invitation, if any.
    pub async fn space_invitation_used_by(&self, token: &str) -> Result<Option<Id>, HostError> {
        let token_hash = hash_token(token);
        let row: Option<Option<String>> = sqlx::query_scalar(
            "SELECT used_by FROM space_invitations WHERE token_hash = ? AND used_at IS NOT NULL",
        )
        .bind(token_hash.as_slice())
        .fetch_optional(&self.pool)
        .await?;
        row.flatten()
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
    ) -> Result<Option<(Id, Id, i64, bool)>, HostError> {
        let token_hash = hash_token(token);
        let row = sqlx::query(
            "SELECT space_id, created_by, expires_at, used_at, revoked_at \
             FROM space_invitations WHERE token_hash = ? AND revoked_at IS NULL",
        )
        .bind(token_hash.as_slice())
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let space_id: String = row.try_get("space_id")?;
        let created_by: String = row.try_get("created_by")?;
        Ok(Some((
            space_id.parse().map_err(|_| sqlx::Error::RowNotFound)?,
            created_by.parse().map_err(|_| sqlx::Error::RowNotFound)?,
            row.try_get("expires_at")?,
            row.try_get::<Option<i64>, _>("used_at")?.is_some(),
        )))
    }

    /// Admits an existing Account to a Space and consumes the invitation in
    /// one transaction. An existing member leaves a live invitation pending;
    /// the Account that already consumed it may retry after a later handoff
    /// failure.
    pub async fn accept_space_invitation(
        &self,
        token: &str,
        account_id: Id,
    ) -> Result<(HostSpaceInvitation, bool), HostError> {
        let token_hash = hash_token(token);
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let now = Timestamp::now().as_microseconds();
        let connection = &mut *transaction;
        let result = async {
            let row = sqlx::query(space_invitations_query("WHERE token_hash = ?"))
                .bind(token_hash.as_slice())
                .fetch_optional(&mut *connection)
                .await?
                .ok_or(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ))?;
            let mut invitation = HostSpaceInvitation::from_row(&row)?;
            if invitation.revoked_at.is_some() {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let space_status: Option<String> =
                sqlx::query_scalar("SELECT status FROM spaces WHERE id = ? AND status = 'active'")
                    .bind(invitation.space_id.to_string())
                    .fetch_optional(&mut *connection)
                    .await?;
            if space_status.is_none() {
                return Err(HostError::Invitation("the Space is no longer available"));
            }
            let account: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM accounts WHERE id = ? AND status = 'active'")
                    .bind(account_id.to_string())
                    .fetch_optional(&mut *connection)
                    .await?;
            if account.is_none() {
                return Err(HostError::Invitation("the Account is no longer available"));
            }
            let member = space_membership_in(connection, invitation.space_id, account_id).await?;
            if invitation.is_exhausted() {
                if invitation.used_by == Some(account_id) && member.is_some() {
                    return Ok((invitation, false));
                }
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            if invitation.expires_at <= now {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            if member.is_some() {
                return Ok((invitation, false));
            }
            let previous: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
                "SELECT left_at, cleanup_completed_at FROM space_members \
                 WHERE space_id = ? AND account_id = ?",
            )
            .bind(invitation.space_id.to_string())
            .bind(account_id.to_string())
            .fetch_optional(&mut *connection)
            .await?;
            if previous.is_some_and(|(left_at, cleaned)| left_at.is_some() && cleaned.is_none()) {
                return Err(HostError::MembershipCleanupPending);
            }
            if previous.is_some_and(|(left_at, _)| {
                left_at.is_some_and(|left_at| invitation.created_at <= left_at)
            }) {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let subject = self.subject_for(invitation.space_id, account_id);
            sqlx::query(
                "INSERT INTO space_members (space_id, account_id, role, created_at, subject) \
                 VALUES (?, ?, 'member', ?, ?) \
                 ON CONFLICT(space_id, account_id) DO UPDATE SET \
                      role = 'member', created_at = excluded.created_at, \
                      left_at = NULL, cleanup_completed_at = NULL, \
                      subject = COALESCE(excluded.subject, space_members.subject)",
            )
            .bind(invitation.space_id.to_string())
            .bind(account_id.to_string())
            .bind(now)
            .bind(subject.as_deref())
            .execute(&mut *connection)
            .await?;
            let consumed = sqlx::query(
                "UPDATE space_invitations \
                 SET use_count = use_count + 1, \
                     used_at = CASE WHEN max_uses > 0 AND use_count + 1 >= max_uses THEN ? ELSE used_at END, \
                     used_by = CASE WHEN max_uses > 0 AND use_count + 1 >= max_uses THEN ? ELSE used_by END \
                 WHERE token_hash = ? AND used_at IS NULL AND revoked_at IS NULL \
                       AND (max_uses = 0 OR use_count < max_uses) AND expires_at > ?",
            )
            .bind(now)
            .bind(account_id.to_string())
            .bind(token_hash.as_slice())
            .bind(now)
            .execute(&mut *connection)
            .await?;
            if consumed.rows_affected() == 0 {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            invitation.use_count = invitation.use_count.saturating_add(1);
            if invitation.max_uses > 0 && invitation.use_count >= invitation.max_uses {
                invitation.used_at = Some(now);
                invitation.used_by = Some(account_id);
            }
            Ok((invitation, true))
        }
        .await;
        match result {
            Ok(answer) => {
                transaction.commit().await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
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
    ) -> Result<(HostAccount, HostSession, Id), HostError> {
        let email = email.map(normalize_email).transpose()?;
        let username = username.map(normalize_username).transpose()?;
        if email.is_some() {
            super::HostStore::validate_signup(email.as_deref().unwrap_or_default(), display_name)?;
        } else {
            super::HostStore::validate_local_signup(
                username.as_deref().unwrap_or_default(),
                display_name,
            )?;
        }
        let display_name = display_name.trim();
        let token_hash = hash_token(token);
        let id = Id::new();
        let session_id = Id::new();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let now = Timestamp::now().as_microseconds();
        let connection = &mut *transaction;
        let result = async {
            let row = sqlx::query(space_invitations_query("WHERE token_hash = ?"))
                .bind(token_hash.as_slice())
                .fetch_optional(&mut *connection)
                .await?
                .ok_or(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ))?;
            let invitation = HostSpaceInvitation::from_row(&row)?;
            if invitation.revoked_at.is_some() {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let space_status: Option<String> =
                sqlx::query_scalar("SELECT status FROM spaces WHERE id = ? AND status = 'active'")
                    .bind(invitation.space_id.to_string())
                    .fetch_optional(&mut *connection)
                    .await?;
            if space_status.is_none() {
                return Err(HostError::Invitation("the Space is no longer available"));
            }
            if invitation.is_exhausted() || invitation.expires_at <= now {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            if let Some(email) = &email {
                let existing: Option<i64> =
                    sqlx::query_scalar("SELECT 1 FROM accounts WHERE email = ?")
                        .bind(email)
                        .fetch_optional(&mut *connection)
                        .await?;
                if existing.is_some() {
                    return Err(HostError::AccountExists);
                }
            }
            if let Some(username) = &username {
                let existing: Option<i64> =
                    sqlx::query_scalar("SELECT 1 FROM accounts WHERE lower(username) = ?")
                        .bind(username)
                        .fetch_optional(&mut *connection)
                        .await?;
                if existing.is_some() {
                    return Err(HostError::UsernameTaken);
                }
            }
            if require_code
                && let Some(email) = &email
                && !verify_code_tx(
                    &mut *connection,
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
            let inserted = sqlx::query(
                "INSERT INTO accounts \
                 (id, email, username, display_name, password_hash, is_operator, space_quota, \
                  email_verified, created_at) \
                 VALUES (?, ?, ?, ?, ?, 0, 0, ?, ?)",
            )
            .bind(id.to_string())
            .bind(email.as_deref())
            .bind(username.as_deref())
            .bind(display_name)
            .bind(password_hash)
            .bind(i64::from(require_code))
            .bind(now)
            .execute(&mut *connection)
            .await;
            match inserted {
                Ok(_) => {}
                Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                    return Err(if username.is_some() {
                        HostError::UsernameTaken
                    } else {
                        HostError::AccountExists
                    });
                }
                Err(error) => return Err(error.into()),
            }
            let subject = self.subject_for(invitation.space_id, id);
            sqlx::query(
                "INSERT INTO space_members (space_id, account_id, role, created_at, subject) \
                 VALUES (?, ?, 'member', ?, ?)",
            )
            .bind(invitation.space_id.to_string())
            .bind(id.to_string())
            .bind(now)
            .bind(subject.as_deref())
            .execute(&mut *connection)
            .await?;
            let consumed = sqlx::query(
                "UPDATE space_invitations \
                 SET use_count = use_count + 1, \
                     used_at = CASE WHEN max_uses > 0 AND use_count + 1 >= max_uses THEN ? ELSE used_at END, \
                     used_by = CASE WHEN max_uses > 0 AND use_count + 1 >= max_uses THEN ? ELSE used_by END \
                 WHERE token_hash = ? AND used_at IS NULL AND revoked_at IS NULL \
                       AND (max_uses = 0 OR use_count < max_uses) AND expires_at > ?",
            )
            .bind(now)
            .bind(id.to_string())
            .bind(token_hash.as_slice())
            .bind(now)
            .execute(&mut *connection)
            .await?;
            if consumed.rows_affected() == 0 {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            sqlx::query(
                "INSERT INTO sessions \
                 (id, token_hash, account_id, kind, name, created_at, last_seen) \
                 VALUES (?, ?, ?, 'space-invitation', 'Space invitation', ?, ?)",
            )
            .bind(session_id.to_string())
            .bind(session_hash.as_slice())
            .bind(id.to_string())
            .bind(now)
            .bind(now)
            .execute(&mut *connection)
            .await?;

            Ok((
                HostAccount {
                    id,
                    email,
                    username,
                    email_verified: require_code,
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
                transaction.commit().await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    /// Creates an open-registration Account and its initial Host Session in one
    /// atomic write transaction. When `email_otp` is provided, the Email code is
    /// verified and spent inside the same transaction so any failure leaves it intact.
    #[allow(clippy::too_many_arguments)]
    pub async fn create_open_account(
        &self,
        email: Option<&str>,
        username: Option<&str>,
        display_name: &str,
        password_hash: &str,
        space_quota: u32,
        email_verified: bool,
        session_hash: &[u8; 32],
        client_kind: &str,
        client_name: &str,
        email_otp: Option<(&str, &str)>,
    ) -> Result<(HostAccount, HostSession), HostError> {
        let email = email.map(normalize_email).transpose()?;
        let username = username.map(normalize_username).transpose()?;
        if let Some(email) = email.as_deref() {
            super::HostStore::validate_signup(email, display_name)?;
        } else {
            super::HostStore::validate_local_signup(
                username.as_deref().unwrap_or_default(),
                display_name,
            )?;
        }
        let display_name = display_name.trim();
        let id = Id::new();
        let session_id = Id::new();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let now = Timestamp::now().as_microseconds();
        let connection = &mut *transaction;
        let result = async {
            if let Some(email) = &email {
                let existing: Option<i64> =
                    sqlx::query_scalar("SELECT 1 FROM accounts WHERE email = ?")
                        .bind(email)
                        .fetch_optional(&mut *connection)
                        .await?;
                if existing.is_some() {
                    return Err(HostError::EmailTaken);
                }
            }
            if let Some(username) = &username {
                let existing: Option<i64> =
                    sqlx::query_scalar("SELECT 1 FROM accounts WHERE lower(username) = ?")
                        .bind(username)
                        .fetch_optional(&mut *connection)
                        .await?;
                if existing.is_some() {
                    return Err(HostError::UsernameTaken);
                }
            }
            if let Some((purpose, code)) = email_otp {
                let Some(email) = email.as_deref() else {
                    return Err(HostError::Invalid(
                        "the email code is not valid or has expired".to_owned(),
                    ));
                };
                if !verify_code_tx(&mut *connection, purpose, email, code, now).await? {
                    return Err(HostError::Invalid(
                        "the email code is not valid or has expired".to_owned(),
                    ));
                }
            }
            let inserted = sqlx::query(
                "INSERT INTO accounts \
                 (id, email, username, display_name, password_hash, is_operator, space_quota, \
                  email_verified, created_at) \
                 VALUES (?, ?, ?, ?, ?, 0, ?, ?, ?)",
            )
            .bind(id.to_string())
            .bind(email.as_deref())
            .bind(username.as_deref())
            .bind(display_name)
            .bind(password_hash)
            .bind(i64::from(space_quota))
            .bind(i64::from(email_verified))
            .bind(now)
            .execute(&mut *connection)
            .await;
            match inserted {
                Ok(_) => {}
                Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                    return Err(if username.is_some() {
                        HostError::UsernameTaken
                    } else {
                        HostError::EmailTaken
                    });
                }
                Err(error) => return Err(error.into()),
            }
            sqlx::query(
                "INSERT INTO sessions \
                 (id, token_hash, account_id, kind, name, created_at, last_seen) \
                 VALUES (?, ?, ?, ?, ?, ?, ?)",
            )
            .bind(session_id.to_string())
            .bind(session_hash.as_slice())
            .bind(id.to_string())
            .bind(client_kind)
            .bind(client_name)
            .bind(now)
            .bind(now)
            .execute(&mut *connection)
            .await?;

            Ok((
                HostAccount {
                    id,
                    email,
                    username,
                    email_verified,
                    display_name: display_name.to_owned(),
                    is_operator: false,
                    space_quota,
                    status: "active".to_owned(),
                    created_at: now,
                },
                HostSession {
                    id: session_id,
                    account_id: id,
                    kind: client_kind.to_owned(),
                    name: client_name.to_owned(),
                    passkey_id: None,
                    created_at: now,
                    last_seen: now,
                },
            ))
        }
        .await;
        match result {
            Ok(answer) => {
                transaction.commit().await?;
                Ok(answer)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    /// Adds an active Account as a Member of an active Space without an invitation.
    pub async fn add_space_member(&self, space_id: Id, account_id: Id) -> Result<bool, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let now = Timestamp::now().as_microseconds();
        let connection = &mut *transaction;
        let result = async {
            let space_status: Option<String> =
                sqlx::query_scalar("SELECT status FROM spaces WHERE id = ? AND status = 'active'")
                    .bind(space_id.to_string())
                    .fetch_optional(&mut *connection)
                    .await?;
            if space_status.is_none() {
                return Err(HostError::SpaceNotFound);
            }
            let account: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM accounts WHERE id = ? AND status = 'active'")
                    .bind(account_id.to_string())
                    .fetch_optional(&mut *connection)
                    .await?;
            if account.is_none() {
                return Err(HostError::AccountDisabled);
            }
            if space_membership_in(connection, space_id, account_id)
                .await?
                .is_some()
            {
                return Ok(false);
            }
            let previous: Option<(Option<i64>, Option<i64>)> = sqlx::query_as(
                "SELECT left_at, cleanup_completed_at FROM space_members \
                 WHERE space_id = ? AND account_id = ?",
            )
            .bind(space_id.to_string())
            .bind(account_id.to_string())
            .fetch_optional(&mut *connection)
            .await?;
            if previous.is_some_and(|(left_at, cleaned)| left_at.is_some() && cleaned.is_none()) {
                return Err(HostError::MembershipCleanupPending);
            }
            let subject = self.subject_for(space_id, account_id);
            sqlx::query(
                "INSERT INTO space_members (space_id, account_id, role, created_at, subject) \
                 VALUES (?, ?, 'member', ?, ?) \
                 ON CONFLICT(space_id, account_id) DO UPDATE SET \
                      role = 'member', created_at = excluded.created_at, \
                      left_at = NULL, cleanup_completed_at = NULL, \
                      subject = COALESCE(excluded.subject, space_members.subject)",
            )
            .bind(space_id.to_string())
            .bind(account_id.to_string())
            .bind(now)
            .bind(subject.as_deref())
            .execute(&mut *connection)
            .await?;
            Ok(true)
        }
        .await;
        match result {
            Ok(added) => {
                transaction.commit().await?;
                Ok(added)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    /// Marks an existing Account's email address as verified.
    pub async fn mark_email_verified(&self, account_id: Id) -> Result<(), HostError> {
        sqlx::query("UPDATE accounts SET email_verified = 1 WHERE id = ?")
            .bind(account_id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Marks one Account's address verified only while it still equals `email`.
    pub async fn mark_email_verified_for(
        &self,
        account_id: Id,
        email: &str,
    ) -> Result<bool, HostError> {
        let email = normalize_email(email)?;
        let updated =
            sqlx::query("UPDATE accounts SET email_verified = 1 WHERE id = ? AND email = ?")
                .bind(account_id.to_string())
                .bind(&email)
                .execute(&self.pool)
                .await?;
        Ok(updated.rows_affected() == 1)
    }

    /// Returns the Space one address names.
    pub async fn space_by_address(&self, address: &str) -> Result<Option<HostSpace>, HostError> {
        let row = sqlx::query(spaces_query("WHERE address = ?"))
            .bind(address)
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref()
            .map(HostSpace::from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Returns every Space address, for an address suggestion.
    pub async fn addresses(&self) -> Result<Vec<String>, HostError> {
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT address FROM spaces UNION SELECT address FROM sealed_addresses",
        )
        .fetch_all(&self.pool)
        .await?;
        Ok(rows)
    }

    /// Returns every Space that has not been deleted, whatever its state.
    pub async fn all_spaces(&self) -> Result<Vec<HostSpace>, HostError> {
        let rows = sqlx::query(spaces_query(
            "WHERE deleted_at IS NULL AND status != 'deleted' ORDER BY created_at",
        ))
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(HostSpace::from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Returns the Spaces in one state.
    pub async fn spaces_by_status(&self, status: &str) -> Result<Vec<HostSpace>, HostError> {
        let rows = sqlx::query(spaces_query("WHERE status = ? ORDER BY created_at"))
            .bind(status)
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(HostSpace::from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Forgets a Space row a failed create reserved.
    pub async fn forget_space(&self, id: Id) -> Result<(), HostError> {
        let mut transaction = self.pool.begin().await?;
        let forgotten = sqlx::query("DELETE FROM spaces WHERE id = ? AND status = 'creating'")
            .bind(id.to_string())
            .execute(&mut *transaction)
            .await?;
        if forgotten.rows_affected() == 0 {
            transaction.commit().await?;
            return Ok(());
        }
        sqlx::query("DELETE FROM space_members WHERE space_id = ?")
            .bind(id.to_string())
            .execute(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM space_invitations WHERE space_id = ?")
            .bind(id.to_string())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Returns one Space by identifier.
    pub async fn space(&self, id: Id) -> Result<Option<HostSpace>, HostError> {
        let row = sqlx::query(spaces_query("WHERE id = ?"))
            .bind(id.to_string())
            .fetch_optional(&self.pool)
            .await?;
        row.as_ref()
            .map(HostSpace::from_row)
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
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let connection = &mut *transaction;
        let result = async {
            let row = sqlx::query(spaces_query("WHERE id = ?"))
                .bind(id.to_string())
                .fetch_optional(&mut *connection)
                .await?
                .ok_or(HostError::SpaceNotFound)?;
            let mut space = HostSpace::from_row(&row)?;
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
            let updated = sqlx::query(
                "UPDATE spaces SET status = 'deleted', deleted_at = ?, directory_synced_seq = NULL \
                 WHERE id = ? AND owner_account_id = ? AND deleted_at IS NULL \
                   AND status IN ('active', 'disabled')",
            )
            .bind(now)
            .bind(id.to_string())
            .bind(owner.to_string())
            .execute(&mut *connection)
            .await?;
            if updated.rows_affected() == 0 {
                return Err(HostError::SpaceNotFound);
            }
            sqlx::query(
                "INSERT OR IGNORE INTO sealed_addresses (address, sealed_at) VALUES (?, ?)",
            )
            .bind(&space.address)
            .bind(now)
            .execute(&mut *connection)
            .await?;
            space.status = "deleted".to_owned();
            space.deleted_at = Some(now);
            space.directory_synced_seq = None;
            Ok(space)
        }
        .await;
        match result {
            Ok(space) => {
                transaction.commit().await?;
                Ok(space)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    /// Restores a logically deleted Space inside its seven-day retention
    /// period and revokes every host credential that could admit someone to it.
    /// The address reservation remains: the Space row still owns the address.
    pub async fn restore_deleted_space(&self, id: Id) -> Result<HostSpace, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let connection = &mut *transaction;
        let result = async {
            let now = Timestamp::now().as_microseconds();
            let retention = i64::try_from(DELETED_SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX);
            let row = sqlx::query(spaces_query(
                "WHERE id = ? AND status = 'deleted' AND deleted_at IS NOT NULL \
                 AND deleted_at > ?",
            ))
            .bind(id.to_string())
            .bind(now.saturating_sub(retention))
            .fetch_optional(&mut *connection)
            .await?
            .ok_or(HostError::SpaceNotFound)?;
            let mut space = HostSpace::from_row(&row)?;
            if let Some(deleted_at) = space.deleted_at {
                // Older builds marked every pending Member cleanup complete
                // when the Space was deleted. Those resources were never
                // disposed of, so restore them to the pending set.
                sqlx::query(
                    "UPDATE space_members SET cleanup_completed_at = NULL \
                     WHERE space_id = ? AND left_at IS NOT NULL \
                       AND cleanup_completed_at IS NOT NULL AND cleanup_completed_at >= ?",
                )
                .bind(id.to_string())
                .bind(deleted_at)
                .execute(&mut *connection)
                .await?;
            }
            let updated = sqlx::query(
                "UPDATE spaces SET status = 'active', deleted_at = NULL, directory_synced_seq = NULL \
                 WHERE id = ? AND status = 'deleted' AND deleted_at IS NOT NULL \
                   AND deleted_at > ?",
            )
            .bind(id.to_string())
            .bind(now.saturating_sub(retention))
            .execute(&mut *connection)
            .await?;
            if updated.rows_affected() == 0 {
                return Err(HostError::SpaceNotFound);
            }
            // These credentials belong to the deleted generation. Root Account
            // Sessions and every other Space's credentials stay untouched.
            sqlx::query("DELETE FROM space_sessions WHERE space_id = ?")
                .bind(id.to_string())
                .execute(&mut *connection)
                .await?;
            sqlx::query("DELETE FROM handoffs WHERE space_id = ?")
                .bind(id.to_string())
                .execute(&mut *connection)
                .await?;
            sqlx::query("DELETE FROM space_invitations WHERE space_id = ?")
                .bind(id.to_string())
                .execute(&mut *connection)
                .await?;
            space.status = "active".to_owned();
            space.deleted_at = None;
            space.directory_synced_seq = None;
            Ok(space)
        }
        .await;
        match result {
            Ok(space) => {
                transaction.commit().await?;
                Ok(space)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    /// Releases only the sealed-address row. A retained Space row still owns
    /// its address, so removing this row never makes that address reusable.
    /// Returns false when no reservation exists.
    pub async fn release_sealed_address(&self, address: &str) -> Result<bool, HostError> {
        let released = sqlx::query("DELETE FROM sealed_addresses WHERE address = ?")
            .bind(address)
            .execute(&self.pool)
            .await?;
        Ok(released.rows_affected() > 0)
    }

    /// Returns retained deleted Spaces, newest deletion first.
    pub async fn deleted_spaces(&self) -> Result<Vec<HostSpace>, HostError> {
        let rows = sqlx::query(spaces_query(
            "WHERE status = 'deleted' AND deleted_at IS NOT NULL \
             ORDER BY deleted_at DESC, rowid DESC",
        ))
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(HostSpace::from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Returns deleted Spaces whose cold-retention period ended. The caller
    /// removes each directory before calling `delete_space_row`.
    pub async fn purge_deleted_spaces(&self, before: i64) -> Result<Vec<(Id, String)>, HostError> {
        let rows = sqlx::query(
            "SELECT id, address FROM spaces \
             WHERE deleted_at IS NOT NULL AND deleted_at <= ? ORDER BY deleted_at, id",
        )
        .bind(before)
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let id: String = row.try_get("id")?;
                Ok((
                    id.parse()
                        .map_err(|_| HostError::Invalid("bad Space id".to_owned()))?,
                    row.try_get("address")?,
                ))
            })
            .collect()
    }

    /// Returns every Space row, including deleted rows, for layout validation.
    pub async fn all_space_rows(&self) -> Result<Vec<HostSpace>, HostError> {
        let rows = sqlx::query(spaces_query("ORDER BY created_at"))
            .fetch_all(&self.pool)
            .await?;
        rows.iter()
            .map(HostSpace::from_row)
            .collect::<Result<Vec<_>, _>>()
            .map_err(Into::into)
    }

    /// Deletes one logically deleted Space row after its directory is gone.
    /// The address reservation deliberately remains.
    pub async fn delete_space_row(&self, id: Id) -> Result<(), HostError> {
        sqlx::query("DELETE FROM spaces WHERE id = ? AND deleted_at IS NOT NULL")
            .bind(id.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Reserves a Space row before its home is made.
    pub async fn insert_space(
        &self,
        id: Id,
        address: &str,
        name: &str,
        owner: Id,
    ) -> Result<HostSpace, HostError> {
        let created_at = Timestamp::now().as_microseconds();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let connection = &mut *transaction;
        let result = async {
            if sealed_address_in(connection, address).await? {
                return Err(HostError::AddressTaken);
            }
            let inserted = sqlx::query(
                "INSERT INTO spaces (id, address, name, owner_account_id, status, created_at) \
                 VALUES (?, ?, ?, ?, 'creating', ?)",
            )
            .bind(id.to_string())
            .bind(address)
            .bind(name)
            .bind(owner.to_string())
            .bind(created_at)
            .execute(&mut *connection)
            .await;
            match inserted {
                Ok(_) => {}
                Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                    return Err(HostError::AddressTaken);
                }
                Err(error) => return Err(error.into()),
            }
            let subject = self.subject_for(id, owner);
            sqlx::query(
                "INSERT INTO space_members (space_id, account_id, role, created_at, subject) \
                 VALUES (?, ?, 'owner', ?, ?)",
            )
            .bind(id.to_string())
            .bind(owner.to_string())
            .bind(created_at)
            .bind(subject.as_deref())
            .execute(&mut *connection)
            .await?;

            Ok(HostSpace {
                id,
                address: address.to_owned(),
                name: name.to_owned(),
                owner_account_id: owner,
                status: "creating".to_owned(),
                created_at,
                deleted_at: None,
                directory_synced_seq: None,
            })
        }
        .await;
        match result {
            Ok(space) => {
                transaction.commit().await?;
                Ok(space)
            }
            Err(error) => {
                let _ = transaction.rollback().await;
                Err(error)
            }
        }
    }

    /// Reserves a Space row, checking the Account's quota under the write lock.
    ///
    /// Two creates that both read the last free slot cannot both insert: the
    /// quota check and the insert share one immediate transaction.
    pub async fn reserve_space(
        &self,
        id: Id,
        address: &str,
        name: &str,
        owner: Id,
        quota: u32,
        deployment_max: Option<u32>,
    ) -> Result<HostSpace, HostError> {
        let created_at = Timestamp::now().as_microseconds();
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let connection = &mut *transaction;
        let result = async {
            let owned: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM spaces \
                 WHERE owner_account_id = ? AND deleted_at IS NULL \
                 AND status IN ('active', 'creating', 'disabled')",
            )
            .bind(owner.to_string())
            .fetch_one(&mut *connection)
            .await?;
            if owned >= i64::from(quota) {
                return Err(HostError::Quota);
            }
            if let Some(max) = deployment_max {
                let total: i64 = sqlx::query_scalar(
                    "SELECT COUNT(*) FROM spaces WHERE deleted_at IS NULL \
                     AND status IN ('active', 'creating', 'disabled')",
                )
                .fetch_one(&mut *connection)
                .await?;
                if total >= i64::from(max) {
                    return Err(HostError::Capacity);
                }
            }
            if sealed_address_in(connection, address).await? {
                return Err(HostError::AddressTaken);
            }
            let inserted = sqlx::query(
                "INSERT INTO spaces (id, address, name, owner_account_id, status, created_at) \
                 VALUES (?, ?, ?, ?, 'creating', ?)",
            )
            .bind(id.to_string())
            .bind(address)
            .bind(name)
            .bind(owner.to_string())
            .bind(created_at)
            .execute(&mut *connection)
            .await;
            match inserted {
                Ok(_) => {}
                Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                    return Err(HostError::AddressTaken);
                }
                Err(error) => return Err(error.into()),
            }
            let subject = self.subject_for(id, owner);
            sqlx::query(
                "INSERT INTO space_members (space_id, account_id, role, created_at, subject) \
                 VALUES (?, ?, 'owner', ?, ?)",
            )
            .bind(id.to_string())
            .bind(owner.to_string())
            .bind(created_at)
            .bind(subject.as_deref())
            .execute(&mut *connection)
            .await?;

            Ok(HostSpace {
                id,
                address: address.to_owned(),
                name: name.to_owned(),
                owner_account_id: owner,
                status: "creating".to_owned(),
                created_at,
                deleted_at: None,
                directory_synced_seq: None,
            })
        }
        .await;
        match result {
            Ok(space) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(space)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    /// Returns every session identifier one account signed in.
    pub async fn session_ids(&self, account: Id) -> Result<Vec<Id>, HostError> {
        let rows = sqlx::query_scalar::<_, String>("SELECT id FROM sessions WHERE account_id = ?")
            .bind(account.to_string())
            .fetch_all(&self.pool)
            .await?;
        rows.into_iter()
            .map(|id| {
                id.parse()
                    .map_err(|_| HostError::Invalid("bad session id".to_owned()))
            })
            .collect()
    }

    /// Marks a reserved Space active.
    pub async fn activate_space(&self, id: Id) -> Result<(), HostError> {
        sqlx::query(
            "UPDATE spaces SET status = 'active' \
             WHERE id = ? AND deleted_at IS NULL",
        )
        .bind(id.to_string())
        .execute(&self.pool)
        .await?;
        Ok(())
    }

    /// Sets one Space's status, returning whether the Space exists.
    pub async fn set_space_status(&self, id: Id, status: &str) -> Result<bool, HostError> {
        if !matches!(status, "active" | "disabled") {
            return Err(HostError::Invalid(
                "a Space status must be active or disabled".to_owned(),
            ));
        }
        let updated =
            sqlx::query("UPDATE spaces SET status = ? WHERE id = ? AND deleted_at IS NULL")
                .bind(status)
                .bind(id.to_string())
                .execute(&self.pool)
                .await?;
        Ok(updated.rows_affected() > 0)
    }

    /// Renames one Space.
    pub async fn rename_space(&self, id: Id, owner: Id, name: &str) -> Result<(), HostError> {
        let changed = sqlx::query(
            "UPDATE spaces SET name = ? \
             WHERE id = ? AND owner_account_id = ? AND deleted_at IS NULL \
               AND status != 'deleted'",
        )
        .bind(name)
        .bind(id.to_string())
        .bind(owner.to_string())
        .execute(&self.pool)
        .await?;
        if changed.rows_affected() == 0 {
            return Err(HostError::SpaceNotFound);
        }
        Ok(())
    }

    /// Counts the available Spaces one account owns.
    pub async fn active_owned(&self, account: Id) -> Result<u32, HostError> {
        let count: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM spaces WHERE owner_account_id = ? AND deleted_at IS NULL \
             AND status IN ('active', 'disabled')",
        )
        .bind(account.to_string())
        .fetch_one(&self.pool)
        .await?;
        Ok(u32::try_from(count).unwrap_or(u32::MAX))
    }

    /// Stores one handoff code and the session it will admit.
    pub async fn create_handoff(
        &self,
        code_hash: &[u8; 32],
        space: Id,
        account: Id,
        host_session: Id,
        expires_at: i64,
    ) -> Result<(), HostError> {
        let inserted = sqlx::query(
            "INSERT INTO handoffs \
             (code_hash, space_id, account_id, host_session_id, created_at, expires_at) \
             SELECT ?, ?, ?, ?, ?, ? \
             WHERE EXISTS (SELECT 1 FROM space_members \
                           WHERE space_id = ? AND account_id = ? AND left_at IS NULL) \
               AND EXISTS (SELECT 1 FROM spaces \
                           WHERE id = ? AND status = 'active' AND deleted_at IS NULL)",
        )
        .bind(code_hash.as_slice())
        .bind(space.to_string())
        .bind(account.to_string())
        .bind(host_session.to_string())
        .bind(Timestamp::now().as_microseconds())
        .bind(expires_at)
        .bind(space.to_string())
        .bind(account.to_string())
        .bind(space.to_string())
        .execute(&self.pool)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(HostError::SpaceNotFound);
        }
        Ok(())
    }

    /// Consumes a handoff code for one Space, answering it once.
    pub async fn consume_handoff(
        &self,
        code_hash: &[u8; 32],
        space: Id,
    ) -> Result<Option<Handoff>, HostError> {
        let now = Timestamp::now().as_microseconds();
        let mut transaction = self.pool.begin().await?;
        let consumed = sqlx::query(
            "UPDATE handoffs SET consumed_at = ? \
             WHERE code_hash = ? AND space_id = ? AND consumed_at IS NULL AND expires_at > ?",
        )
        .bind(now)
        .bind(code_hash.as_slice())
        .bind(space.to_string())
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        if consumed.rows_affected() == 0 {
            transaction.rollback().await?;
            return Ok(None);
        }
        let row = sqlx::query(
            "SELECT account_id, host_session_id FROM handoffs WHERE code_hash = ? AND space_id = ?",
        )
        .bind(code_hash.as_slice())
        .bind(space.to_string())
        .fetch_one(&mut *transaction)
        .await?;
        let account: String = row.try_get("account_id")?;
        let host_session: String = row.try_get("host_session_id")?;
        transaction.commit().await?;

        Ok(Some(Handoff {
            account_id: account
                .parse()
                .map_err(|_| HostError::Invalid("bad account id".to_owned()))?,
            host_session_id: host_session
                .parse()
                .map_err(|_| HostError::Invalid("bad session id".to_owned()))?,
        }))
    }

    /// Locks and rechecks one live root Session inside the issuance transaction.
    async fn lock_live_host_session_in(
        connection: &mut SqliteConnection,
        account: Id,
        host_session: Id,
    ) -> Result<bool, HostError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let live: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM sessions s JOIN accounts a ON a.id = s.account_id \
             WHERE s.id = ? AND s.account_id = ? AND a.status = 'active' \
             AND s.last_seen > ? AND s.created_at > ?",
        )
        .bind(host_session.to_string())
        .bind(account.to_string())
        .bind(idle)
        .bind(aged)
        .fetch_optional(&mut *connection)
        .await?;
        Ok(live.is_some())
    }

    /// Stores a Space credential for one host session, returning its token.
    pub async fn issue_space_session(
        &self,
        space: Id,
        account: Id,
        host_session: Id,
    ) -> Result<String, HostError> {
        let token = random_token();
        let token_hash = hash_token(&token);
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        if !Self::lock_live_host_session_in(&mut transaction, account, host_session).await? {
            return Err(HostError::SpaceNotFound);
        }
        let inserted = sqlx::query(
            "INSERT INTO space_sessions \
             (id, token_hash, space_id, account_id, host_session_id, created_at, last_seen) \
             SELECT ?, ?, ?, ?, ?, ?, ? \
             WHERE EXISTS (SELECT 1 FROM space_members \
                           WHERE space_id = ? AND account_id = ? AND left_at IS NULL)",
        )
        .bind(Id::new().to_string())
        .bind(token_hash.as_slice())
        .bind(space.to_string())
        .bind(account.to_string())
        .bind(host_session.to_string())
        .bind(Timestamp::now().as_microseconds())
        .bind(Timestamp::now().as_microseconds())
        .bind(space.to_string())
        .bind(account.to_string())
        .execute(&mut *transaction)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(HostError::SpaceNotFound);
        }
        transaction.commit().await?;

        Ok(token)
    }

    /// Stores a Space credential only while the consumed handoff that
    /// admitted it still exists, so a removal between the two steps wins.
    pub async fn issue_space_session_from_handoff(
        &self,
        space: Id,
        account: Id,
        host_session: Id,
        code_hash: &[u8; 32],
    ) -> Result<String, HostError> {
        let token = random_token();
        let token_hash = hash_token(&token);
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        if !Self::lock_live_host_session_in(&mut transaction, account, host_session).await? {
            return Err(HostError::SpaceNotFound);
        }
        let inserted = sqlx::query(
            "INSERT INTO space_sessions              (id, token_hash, space_id, account_id, host_session_id, created_at, last_seen)              SELECT ?, ?, ?, ?, ?, ?, ?              WHERE EXISTS (SELECT 1 FROM space_members                            WHERE space_id = ? AND account_id = ? AND left_at IS NULL)                AND EXISTS (SELECT 1 FROM handoffs                            WHERE code_hash = ? AND space_id = ? AND account_id = ?                              AND host_session_id = ? AND consumed_at IS NOT NULL)",
        )
        .bind(Id::new().to_string())
        .bind(token_hash.as_slice())
        .bind(space.to_string())
        .bind(account.to_string())
        .bind(host_session.to_string())
        .bind(Timestamp::now().as_microseconds())
        .bind(Timestamp::now().as_microseconds())
        .bind(space.to_string())
        .bind(account.to_string())
        .bind(code_hash.as_slice())
        .bind(space.to_string())
        .bind(account.to_string())
        .bind(host_session.to_string())
        .execute(&mut *transaction)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(HostError::SpaceNotFound);
        }
        transaction.commit().await?;

        Ok(token)
    }

    /// Resolves a Space credential to the host session behind it.
    pub async fn resolve_space_session(
        &self,
        space: Id,
        token: &str,
    ) -> Result<Option<SpaceSession>, HostError> {
        let token_hash = hash_token(token);
        let row = sqlx::query(
            "SELECT space_id, account_id, host_session_id FROM space_sessions \
             WHERE token_hash = ? AND space_id = ?",
        )
        .bind(token_hash.as_slice())
        .bind(space.to_string())
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        Ok(Some(SpaceSession {
            space_id: row
                .try_get::<String, _>("space_id")?
                .parse()
                .map_err(|_| HostError::Invalid("bad space id".to_owned()))?,
            account_id: row
                .try_get::<String, _>("account_id")?
                .parse()
                .map_err(|_| HostError::Invalid("bad account id".to_owned()))?,
            host_session_id: row
                .try_get::<String, _>("host_session_id")?
                .parse()
                .map_err(|_| HostError::Invalid("bad session id".to_owned()))?,
        }))
    }

    /// Ends every credential for one host session in one Space, leaving the
    /// root session and the same host session's other Spaces signed in.
    pub async fn revoke_space_session(&self, space: Id, host_session: Id) -> Result<(), HostError> {
        let mut connection = self.pool.begin().await?;
        sqlx::query("DELETE FROM space_sessions WHERE space_id = ? AND host_session_id = ?")
            .bind(space.to_string())
            .bind(host_session.to_string())
            .execute(&mut *connection)
            .await?;
        // A handoff that has not been exchanged yet would mint a fresh Space
        // credential after the sign-out. Consumed handoffs are already dead.
        sqlx::query("DELETE FROM handoffs WHERE space_id = ? AND host_session_id = ?")
            .bind(space.to_string())
            .bind(host_session.to_string())
            .execute(&mut *connection)
            .await?;
        connection.commit().await?;
        Ok(())
    }

    /// Stores the one-time token that creates the first Operator.
    pub async fn create_operator_token(
        &self,
        token_hash: &[u8; 32],
        expires_at: i64,
    ) -> Result<(), HostError> {
        let mut transaction = self.pool.begin().await?;
        // One live setup token at a time: a restart with no Account replaces
        // the old one instead of leaving several that can each create one.
        sqlx::query("DELETE FROM operator_tokens WHERE used_at IS NULL")
            .execute(&mut *transaction)
            .await?;
        sqlx::query(
            "INSERT INTO operator_tokens (token_hash, expires_at) VALUES (?, ?) \
             ON CONFLICT(token_hash) DO UPDATE SET \
             expires_at = excluded.expires_at, used_at = NULL",
        )
        .bind(token_hash.as_slice())
        .bind(expires_at)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(())
    }

    /// Returns whether a Space address is free.
    pub async fn address_free(&self, address: &str) -> Result<bool, HostError> {
        let taken: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM spaces WHERE address = ? \
             UNION ALL SELECT 1 FROM sealed_addresses WHERE address = ? LIMIT 1",
        )
        .bind(address)
        .bind(address)
        .fetch_optional(&self.pool)
        .await?;
        Ok(taken.is_none())
    }

    /// Returns whether a deleted or purged Space reserved an address.
    pub async fn sealed_address(&self, address: &str) -> Result<bool, HostError> {
        let mut connection = self.pool.acquire().await?;
        sealed_address_in(&mut connection, address).await
    }
}

/// The columns every `HostAccount` read expects. Reads name their columns
/// instead of `SELECT *`: SQLx's SQLite statement cache keeps the column
/// metadata from prepare time, so a migration that widens a table can leave a
/// cached statement describing the old width and `SqliteRow::current` panics
/// indexing it.
const ACCOUNT_COLUMNS: &str = "id, email, username, display_name, password_hash, is_operator, \
      space_quota, status, email_verified, created_at";

/// The columns every `HostSpace` read expects.
const SPACE_COLUMNS: &str =
    "id, address, name, owner_account_id, status, created_at, deleted_at, directory_synced_seq";

/// The columns every `HostSpaceInvitation` read expects.
const SPACE_INVITATION_COLUMNS: &str = "id, space_id, created_by, created_at, expires_at, \
      used_at, used_by, revoked_at, label, max_uses, use_count";

fn accounts_query(rest: &'static str) -> sqlx::AssertSqlSafe<String> {
    sqlx::AssertSqlSafe(format!("SELECT {ACCOUNT_COLUMNS} FROM accounts {rest}"))
}

fn spaces_query(rest: &'static str) -> sqlx::AssertSqlSafe<String> {
    sqlx::AssertSqlSafe(format!("SELECT {SPACE_COLUMNS} FROM spaces {rest}"))
}

fn space_invitations_query(rest: &'static str) -> sqlx::AssertSqlSafe<String> {
    sqlx::AssertSqlSafe(format!(
        "SELECT {SPACE_INVITATION_COLUMNS} FROM space_invitations {rest}"
    ))
}

async fn migrate(pool: &SqlitePool) -> Result<(), HostError> {
    let version: i64 = sqlx::query_scalar("PRAGMA user_version")
        .fetch_one(pool)
        .await?;
    if version > SCHEMA_VERSION {
        return Err(HostError::Invalid(
            "the host database is newer than this build".to_owned(),
        ));
    }
    if version == SCHEMA_VERSION {
        let mut connection = pool.acquire().await?;
        billing::ensure_deployment_billing_schema(&mut connection).await?;
        ensure_directory_index_schema(&mut connection).await?;
        return Ok(());
    }
    let mut transaction = pool.begin().await?;
    if version == 0 {
        // A new database writes the current schema directly.
        for statement in SCHEMA {
            sqlx::query(statement).execute(&mut *transaction).await?;
        }
        sqlx::query(ACCOUNT_USERNAME_INDEX)
            .execute(&mut *transaction)
            .await?;
        billing::ensure_deployment_billing_schema(&mut transaction).await?;
        ensure_directory_index_schema(&mut transaction).await?;
    } else {
        // Every migration leaves existing tables untouched and creates any
        // tables added since that schema version.
        for statement in SCHEMA {
            sqlx::query(statement).execute(&mut *transaction).await?;
        }
        // Both v1 and v2 already have an Accounts table without this column.
        if version < 3 {
            sqlx::query("ALTER TABLE accounts ADD COLUMN status TEXT NOT NULL DEFAULT 'active'")
                .execute(&mut *transaction)
                .await?;
        }
        if version < 5 {
            sqlx::query(
                "ALTER TABLE accounts ADD COLUMN email_verified INTEGER NOT NULL DEFAULT 0",
            )
            .execute(&mut *transaction)
            .await?;
        }
        if version < 7 {
            let columns: Vec<String> =
                sqlx::query_scalar("SELECT name FROM pragma_table_info('spaces')")
                    .fetch_all(&mut *transaction)
                    .await?;
            if !columns.iter().any(|column| column == "deleted_at") {
                sqlx::query("ALTER TABLE spaces ADD COLUMN deleted_at INTEGER")
                    .execute(&mut *transaction)
                    .await?;
            }
        }
        if version < 8 {
            let columns: Vec<String> =
                sqlx::query_scalar("SELECT name FROM pragma_table_info('space_members')")
                    .fetch_all(&mut *transaction)
                    .await?;
            if !columns.iter().any(|column| column == "left_at") {
                sqlx::query("ALTER TABLE space_members ADD COLUMN left_at INTEGER")
                    .execute(&mut *transaction)
                    .await?;
            }
            if !columns
                .iter()
                .any(|column| column == "cleanup_completed_at")
            {
                sqlx::query("ALTER TABLE space_members ADD COLUMN cleanup_completed_at INTEGER")
                    .execute(&mut *transaction)
                    .await?;
            }
            // Older Spaces predate explicit owner Memberships. The delegated
            // handoff/session paths now require the authoritative row, so
            // backfill it rather than leaving a legacy Owner unable to enter.
            sqlx::query(
                "INSERT OR IGNORE INTO space_members \
                 (space_id, account_id, role, created_at) \
                 SELECT id, owner_account_id, 'owner', created_at FROM spaces \
                 WHERE deleted_at IS NULL",
            )
            .execute(&mut *transaction)
            .await?;
        }
        if version < 9 {
            let columns: Vec<String> =
                sqlx::query_scalar("SELECT name FROM pragma_table_info('space_invitations')")
                    .fetch_all(&mut *transaction)
                    .await?;
            if !columns.iter().any(|column| column == "revoked_at") {
                sqlx::query("ALTER TABLE space_invitations ADD COLUMN revoked_at INTEGER")
                    .execute(&mut *transaction)
                    .await?;
            }
        }
        if version < 11 {
            for statement in V11_ACCOUNT_REBUILD {
                sqlx::query(statement).execute(&mut *transaction).await?;
            }
            let columns: Vec<String> =
                sqlx::query_scalar("SELECT name FROM pragma_table_info('sessions')")
                    .fetch_all(&mut *transaction)
                    .await?;
            if !columns.iter().any(|column| column == "passkey_id") {
                sqlx::query("ALTER TABLE sessions ADD COLUMN passkey_id BLOB")
                    .execute(&mut *transaction)
                    .await?;
            }
            let columns: Vec<String> =
                sqlx::query_scalar("SELECT name FROM pragma_table_info('space_invitations')")
                    .fetch_all(&mut *transaction)
                    .await?;
            if !columns.iter().any(|column| column == "label") {
                sqlx::query("ALTER TABLE space_invitations ADD COLUMN label TEXT")
                    .execute(&mut *transaction)
                    .await?;
            }
        }
        if version < 12 {
            ensure_security_schema(&mut transaction).await?;
        }
        billing::ensure_deployment_billing_schema(&mut transaction).await?;
        ensure_directory_index_schema(&mut transaction).await?;
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "PRAGMA user_version = {SCHEMA_VERSION}"
    )))
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;

    Ok(())
}

/// Adds the nullable directory watermark column, `space_members.subject`, and
/// both partial subject indexes idempotently to fresh and existing Host DBs.
async fn ensure_directory_index_schema(connection: &mut SqliteConnection) -> Result<(), HostError> {
    let space_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('spaces')")
            .fetch_all(&mut *connection)
            .await?;
    if !space_columns
        .iter()
        .any(|column| column == "directory_synced_seq")
    {
        sqlx::query("ALTER TABLE spaces ADD COLUMN directory_synced_seq INTEGER")
            .execute(&mut *connection)
            .await?;
    }
    let member_columns: Vec<String> =
        sqlx::query_scalar("SELECT name FROM pragma_table_info('space_members')")
            .fetch_all(&mut *connection)
            .await?;
    if !member_columns.iter().any(|column| column == "subject") {
        sqlx::query("ALTER TABLE space_members ADD COLUMN subject TEXT")
            .execute(&mut *connection)
            .await?;
    }
    for index in [
        "CREATE INDEX IF NOT EXISTS space_members_space_subject \
         ON space_members(space_id, subject) WHERE subject IS NOT NULL",
        "CREATE INDEX IF NOT EXISTS space_members_subject \
         ON space_members(subject) WHERE subject IS NOT NULL",
    ] {
        sqlx::query(index).execute(&mut *connection).await?;
    }
    Ok(())
}

/// The physical shape a freshly migrated SQLite Host database carries.
///
/// The DDL drift test compares this with the PostgreSQL Host baseline without
/// duplicating either catalog.
#[cfg(all(test, feature = "postgres"))]
pub(crate) type HostIndexSnapshot = (
    String,
    String,
    Vec<Option<String>>,
    Option<String>,
    String,
    bool,
);

#[cfg(all(test, feature = "postgres"))]
pub(crate) struct HostSchemaSnapshot {
    /// Table name to `(column, declared type, NOT NULL, primary-key ordinal)`.
    pub tables: std::collections::BTreeMap<String, Vec<(String, String, bool, i64)>>,
    /// Explicit `CREATE INDEX` objects: `(name, table, columns, predicate, SQL, UNIQUE)`.
    pub indexes: Vec<HostIndexSnapshot>,
    /// Table name to its UNIQUE constraint column groups.
    pub unique: std::collections::BTreeMap<String, Vec<Vec<String>>>,
}

/// Opens a temporary Host database and returns its migrated SQLite shape.
#[cfg(all(test, feature = "postgres"))]
pub(crate) async fn schema_snapshot(root: &std::path::Path) -> HostSchemaSnapshot {
    let store = SqliteHostStore::open(root)
        .await
        .expect("a fresh SQLite Host database");
    let mut tables = std::collections::BTreeMap::new();
    let mut unique = std::collections::BTreeMap::new();
    let names: Vec<String> = sqlx::query_scalar(
        "SELECT name FROM sqlite_master \
         WHERE type = 'table' AND name NOT LIKE 'sqlite_%' ORDER BY name",
    )
    .fetch_all(&store.pool)
    .await
    .expect("the Host catalog");
    for name in names {
        let rows: Vec<(String, String, i64, i64)> = sqlx::query_as(
            "SELECT name, type, \"notnull\", pk FROM pragma_table_info(?) ORDER BY cid",
        )
        .bind(&name)
        .fetch_all(&store.pool)
        .await
        .expect("a Host table shape");
        tables.insert(
            name.clone(),
            rows.into_iter()
                .map(|(column, data_type, not_null, primary_key)| {
                    (column, data_type, not_null != 0, primary_key)
                })
                .collect(),
        );
        let unique_indexes: Vec<(String, String)> =
            sqlx::query_as("SELECT name, origin FROM pragma_index_list(?) ORDER BY name")
                .bind(&name)
                .fetch_all(&store.pool)
                .await
                .expect("Host UNIQUE constraints");
        let mut groups = Vec::new();
        for (index_name, origin) in unique_indexes {
            if origin != "u" {
                continue;
            }
            let columns: Vec<(Option<String>,)> =
                sqlx::query_as("SELECT name FROM pragma_index_info(?) ORDER BY seqno")
                    .bind(&index_name)
                    .fetch_all(&store.pool)
                    .await
                    .expect("Host UNIQUE columns");
            groups.push(
                columns
                    .into_iter()
                    .map(|(column,)| column.expect("a UNIQUE constraint has plain columns"))
                    .collect(),
            );
        }
        unique.insert(name, groups);
    }
    let index_rows: Vec<(String, Option<String>)> = sqlx::query_as(
        "SELECT name, sql FROM sqlite_master \
         WHERE type = 'index' AND sql IS NOT NULL ORDER BY name",
    )
    .fetch_all(&store.pool)
    .await
    .expect("the Host index catalog");
    let mut indexes = Vec::new();
    for (name, sql) in index_rows {
        let sql = sql.expect("an explicit Host index has SQL text");
        let table = sql
            .split_once(" ON ")
            .and_then(|(_, rest)| rest.split_once('('))
            .map(|(table, _)| table.trim().to_owned())
            .expect("a Host index names its table");
        let columns: Vec<Option<String>> =
            sqlx::query_as("SELECT name FROM pragma_index_info(?) ORDER BY seqno")
                .bind(&name)
                .fetch_all(&store.pool)
                .await
                .expect("Host index columns")
                .into_iter()
                .map(|(column,): (Option<String>,)| column)
                .collect();
        let predicate = sql
            .split_once(" WHERE ")
            .map(|(_, predicate)| predicate.trim().to_owned());
        let unique = sql.to_ascii_uppercase().starts_with("CREATE UNIQUE INDEX");
        indexes.push((name, table, columns, predicate, sql, unique));
    }
    HostSchemaSnapshot {
        tables,
        indexes,
        unique,
    }
}

/// Adds the schema 12 security tables idempotently to an older Host database.
/// Introspection keeps a retried or partially expanded v11 database usable.
async fn ensure_security_schema(connection: &mut SqliteConnection) -> Result<(), HostError> {
    for (kind, name, statement) in [
        (
            "table",
            "passkeys",
            "CREATE TABLE IF NOT EXISTS passkeys (\
                credential_id BLOB PRIMARY KEY, account_id TEXT NOT NULL, \
                passkey_json TEXT NOT NULL, name TEXT, created_at INTEGER NOT NULL)",
        ),
        (
            "table",
            "authenticators",
            "CREATE TABLE IF NOT EXISTS authenticators (\
                account_id TEXT PRIMARY KEY, sealed_seed BLOB NOT NULL, \
                confirmed INTEGER NOT NULL DEFAULT 0, last_step INTEGER, \
                updated_at INTEGER NOT NULL)",
        ),
        (
            "table",
            "device_logins",
            "CREATE TABLE IF NOT EXISTS device_logins (\
                device_id TEXT PRIMARY KEY, code_hash BLOB NOT NULL UNIQUE, \
                poll_hash BLOB NOT NULL, token_hash BLOB NOT NULL, \
                client_name TEXT NOT NULL, status TEXT NOT NULL, account_id TEXT, \
                expires_at INTEGER NOT NULL, created_at INTEGER NOT NULL)",
        ),
        (
            "index",
            "device_logins_code_hash",
            "CREATE INDEX IF NOT EXISTS device_logins_code_hash ON device_logins(code_hash)",
        ),
    ] {
        let exists: Option<String> =
            sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = ? AND name = ?")
                .bind(kind)
                .bind(name)
                .fetch_optional(&mut *connection)
                .await?;
        if exists.is_none() {
            sqlx::query(statement).execute(&mut *connection).await?;
        }
    }
    Ok(())
}

const SCHEMA: [&str; 19] = [
    "CREATE TABLE IF NOT EXISTS accounts (\
        id TEXT PRIMARY KEY, email TEXT UNIQUE, username TEXT, \
        display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
        is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
        status TEXT NOT NULL DEFAULT 'active', email_verified INTEGER NOT NULL DEFAULT 0, \
        created_at INTEGER NOT NULL, \
        CHECK (email IS NOT NULL OR username IS NOT NULL))",
    "CREATE TABLE IF NOT EXISTS sessions (\
        id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
        account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
        created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL, passkey_id BLOB)",
    "CREATE TABLE IF NOT EXISTS spaces (\
         id TEXT PRIMARY KEY, address TEXT NOT NULL UNIQUE, \
         name TEXT NOT NULL, owner_account_id TEXT NOT NULL, \
         status TEXT NOT NULL, created_at INTEGER NOT NULL, deleted_at INTEGER, \
         directory_synced_seq INTEGER)",
    "CREATE TABLE IF NOT EXISTS sealed_addresses (\
         address TEXT PRIMARY KEY, sealed_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS space_sessions (\
        id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
        space_id TEXT NOT NULL, account_id TEXT NOT NULL, \
        host_session_id TEXT NOT NULL, created_at INTEGER NOT NULL, \
        last_seen INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS handoffs (\
        code_hash BLOB PRIMARY KEY, space_id TEXT NOT NULL, \
        account_id TEXT NOT NULL, host_session_id TEXT NOT NULL, \
        created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, \
        consumed_at INTEGER)",
    "CREATE TABLE IF NOT EXISTS operator_tokens (\
        token_hash BLOB PRIMARY KEY, expires_at INTEGER NOT NULL, used_at INTEGER)",
    "CREATE TABLE IF NOT EXISTS account_invitations (\
         id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, quota INTEGER NOT NULL, \
         created_by TEXT NOT NULL, created_at INTEGER NOT NULL, expires_at INTEGER NOT NULL, \
         used_at INTEGER, used_by TEXT)",
    "CREATE TABLE IF NOT EXISTS email_codes (\
         id TEXT PRIMARY KEY, purpose TEXT NOT NULL, email TEXT NOT NULL, \
         code_hash BLOB NOT NULL, created_at INTEGER NOT NULL, \
         expires_at INTEGER NOT NULL, used_at INTEGER, \
         attempts INTEGER NOT NULL DEFAULT 0)",
    "CREATE TABLE IF NOT EXISTS space_members (\
         space_id TEXT, account_id TEXT, role TEXT NOT NULL, created_at INTEGER, \
         left_at INTEGER, cleanup_completed_at INTEGER, subject TEXT, \
         PRIMARY KEY(space_id, account_id))",
    "CREATE TABLE IF NOT EXISTS space_invitations (\
         id TEXT PRIMARY KEY, token_hash BLOB UNIQUE, space_id TEXT, created_by TEXT, \
         created_at INTEGER, expires_at INTEGER, used_at INTEGER, used_by TEXT, \
         revoked_at INTEGER, label TEXT, max_uses INTEGER NOT NULL DEFAULT 1, \
         use_count INTEGER NOT NULL DEFAULT 0)",
    "CREATE INDEX IF NOT EXISTS spaces_owner ON spaces(owner_account_id, status)",
    "CREATE INDEX IF NOT EXISTS email_codes_purpose_email ON email_codes(purpose, email)",
    "CREATE INDEX IF NOT EXISTS space_members_account ON space_members(account_id, space_id)",
    "CREATE INDEX IF NOT EXISTS space_invitations_space \
     ON space_invitations(space_id, used_at, expires_at)",
    "CREATE TABLE IF NOT EXISTS passkeys (\
         credential_id BLOB PRIMARY KEY, account_id TEXT NOT NULL, \
         passkey_json TEXT NOT NULL, name TEXT, created_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS authenticators (\
         account_id TEXT PRIMARY KEY, sealed_seed BLOB NOT NULL, \
         confirmed INTEGER NOT NULL DEFAULT 0, last_step INTEGER, \
         updated_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS device_logins (\
         device_id TEXT PRIMARY KEY, code_hash BLOB NOT NULL UNIQUE, \
         poll_hash BLOB NOT NULL, token_hash BLOB NOT NULL, \
         client_name TEXT NOT NULL, status TEXT NOT NULL, account_id TEXT, \
         expires_at INTEGER NOT NULL, created_at INTEGER NOT NULL)",
    "CREATE INDEX IF NOT EXISTS device_logins_code_hash ON device_logins(code_hash)",
];

const ACCOUNT_USERNAME_INDEX: &str = "CREATE UNIQUE INDEX IF NOT EXISTS accounts_username \
    ON accounts(lower(username)) WHERE username IS NOT NULL";

const V11_ACCOUNT_REBUILD: [&str; 5] = [
    "CREATE TABLE accounts_v11 (\
         id TEXT PRIMARY KEY, email TEXT UNIQUE, username TEXT, \
         display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
         is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
         status TEXT NOT NULL DEFAULT 'active', email_verified INTEGER NOT NULL DEFAULT 0, \
         created_at INTEGER NOT NULL, \
         CHECK (email IS NOT NULL OR username IS NOT NULL))",
    "INSERT INTO accounts_v11 \
         (id, email, username, display_name, password_hash, is_operator, space_quota, \
          status, email_verified, created_at) \
         SELECT id, email, NULL, display_name, password_hash, is_operator, space_quota, \
                status, email_verified, created_at FROM accounts",
    "DROP TABLE accounts",
    "ALTER TABLE accounts_v11 RENAME TO accounts",
    ACCOUNT_USERNAME_INDEX,
];

const LIVE_INVITATION_QUOTA_SQL: &str = "SELECT quota FROM account_invitations \
                                      WHERE token_hash = ? AND used_at IS NULL AND expires_at > ?";

/// Returns the cutoffs a live host session is newer than.
fn liveness_cutoffs(now: i64) -> (i64, i64) {
    (
        now.saturating_sub(SESSION_IDLE_TTL_SECS.saturating_mul(1_000_000)),
        now.saturating_sub(SESSION_AGE_TTL_SECS.saturating_mul(1_000_000)),
    )
}

fn parse_revocation_credentials(rows: Vec<(String, String)>) -> Result<Vec<(Id, Id)>, HostError> {
    rows.into_iter()
        .map(|(space, session)| {
            Ok((
                space
                    .parse()
                    .map_err(|_| HostError::Invalid("bad Space id".to_owned()))?,
                session
                    .parse()
                    .map_err(|_| HostError::Invalid("bad session id".to_owned()))?,
            ))
        })
        .collect()
}

/// Deletes every credential row one Account holds inside a recovery
/// transaction. Tables an older physical schema never had are skipped, so the
/// command never creates a table or migrates the database.
async fn clear_offline_credentials(
    connection: &mut SqliteConnection,
    account: Id,
    remove_authenticator: bool,
) -> Result<(SessionRevocation, usize, bool), HostError> {
    let removed: Vec<String> =
        sqlx::query_scalar("DELETE FROM sessions WHERE account_id = ? RETURNING id")
            .bind(account.to_string())
            .fetch_all(&mut *connection)
            .await?;
    let sessions = removed
        .into_iter()
        .map(|id| {
            id.parse()
                .map_err(|_| HostError::Invalid("bad session id".to_owned()))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let rows: Vec<(String, String)> = sqlx::query_as(
        "DELETE FROM space_sessions \
         WHERE account_id = ? RETURNING space_id, host_session_id",
    )
    .bind(account.to_string())
    .fetch_all(&mut *connection)
    .await?;
    let credentials = parse_revocation_credentials(rows)?;
    let mut revoked_handoffs = 0;
    if sqlite_table_exists(&mut *connection, "handoffs").await? {
        revoked_handoffs = usize::try_from(
            sqlx::query("DELETE FROM handoffs WHERE account_id = ?")
                .bind(account.to_string())
                .execute(&mut *connection)
                .await?
                .rows_affected(),
        )
        .unwrap_or(usize::MAX);
    }
    let mut removed_authenticator = false;
    if remove_authenticator && sqlite_table_exists(&mut *connection, "authenticators").await? {
        removed_authenticator = sqlx::query("DELETE FROM authenticators WHERE account_id = ?")
            .bind(account.to_string())
            .execute(&mut *connection)
            .await?
            .rows_affected()
            != 0;
    }
    Ok((
        SessionRevocation {
            account_id: account,
            sessions,
            credentials,
        },
        revoked_handoffs,
        removed_authenticator,
    ))
}

async fn sqlite_table_exists(
    connection: &mut SqliteConnection,
    name: &str,
) -> Result<bool, HostError> {
    let found: Option<String> =
        sqlx::query_scalar("SELECT name FROM sqlite_master WHERE type = 'table' AND name = ?")
            .bind(name)
            .fetch_optional(connection)
            .await?;
    Ok(found.is_some())
}

/// Reads a Membership inside the caller's transaction. The Owner fallback
/// keeps Spaces made before the Membership table usable without inventing
/// Member rows for them.
async fn space_membership_in(
    connection: &mut SqliteConnection,
    space_id: Id,
    account_id: Id,
) -> Result<Option<String>, HostError> {
    let role: Option<String> = sqlx::query_scalar(
        "SELECT role FROM (\
             SELECT role, 0 AS membership_order FROM space_members \
              WHERE space_id = ? AND account_id = ? AND left_at IS NULL \
             UNION ALL \
             SELECT 'owner', 1 FROM spaces WHERE id = ? AND owner_account_id = ?) \
         ORDER BY membership_order LIMIT 1",
    )
    .bind(space_id.to_string())
    .bind(account_id.to_string())
    .bind(space_id.to_string())
    .bind(account_id.to_string())
    .fetch_optional(&mut *connection)
    .await?;
    Ok(role)
}

/// Reads the permanent address reservation inside the caller's transaction.
async fn sealed_address_in(
    connection: &mut SqliteConnection,
    address: &str,
) -> Result<bool, HostError> {
    let sealed: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM sealed_addresses WHERE address = ?")
            .bind(address)
            .fetch_optional(&mut *connection)
            .await?;
    Ok(sealed.is_some())
}

/// Makes a random URL-safe secret.
pub(crate) fn random_token() -> String {
    use rand::RngExt as _;
    let mut bytes = [0_u8; 32];
    rand::rng().fill(&mut bytes);
    URL_SAFE_NO_PAD.encode(bytes)
}

/// Returns a secret's SHA-256 digest.
pub(crate) fn hash_token(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

/// Binds one email code to the exact Space invitation it verifies.
pub(crate) fn space_invitation_code_purpose(invitation: Id) -> String {
    format!("space-invite:{invitation}")
}

/// Makes a six-digit code, including codes with leading zeroes.
fn random_email_code() -> String {
    use rand::RngExt as _;
    let mut bytes = [0_u8; 4];
    rand::rng().fill(&mut bytes);
    format!("{:06}", u32::from_ne_bytes(bytes) % 1_000_000)
}

/// Hashes all of an email code's binding context.
fn hash_email_code(purpose: &str, email: &str, code: &str) -> [u8; 32] {
    let mut hash = Sha256::new();
    hash.update(purpose.as_bytes());
    hash.update(b"\0");
    hash.update(email.as_bytes());
    hash.update(b"\0");
    hash.update(code.as_bytes());
    hash.finalize().into()
}

/// Verifies and spends the newest live code for one purpose and address.
///
/// The caller owns the transaction. In particular, a business failure after a
/// successful verification must roll back the `used_at` update with the rest
/// of its writes.
async fn verify_code_tx(
    connection: &mut SqliteConnection,
    purpose: &str,
    email: &str,
    code: &str,
    now: i64,
) -> Result<bool, HostError> {
    let email = normalize_email(email)?;
    let code_hash = hash_email_code(purpose, &email, code);
    let row = sqlx::query(
        "SELECT id, code_hash, attempts, expires_at FROM email_codes \
         WHERE purpose = ? AND email = ? AND used_at IS NULL \
         ORDER BY created_at DESC, rowid DESC LIMIT 1",
    )
    .bind(purpose)
    .bind(&email)
    .fetch_optional(&mut *connection)
    .await?;
    let Some(row) = row else {
        return Ok(false);
    };
    let attempts: i64 = row.try_get("attempts")?;
    let expires_at: i64 = row.try_get("expires_at")?;
    if attempts >= 5 || expires_at <= now {
        return Ok(false);
    }
    let id: String = row.try_get("id")?;
    let stored_hash: Vec<u8> = row.try_get("code_hash")?;
    use subtle::ConstantTimeEq as _;
    if !bool::from(stored_hash.as_slice().ct_eq(code_hash.as_slice())) {
        sqlx::query("UPDATE email_codes SET attempts = ? WHERE id = ?")
            .bind(attempts + 1)
            .bind(id)
            .execute(&mut *connection)
            .await?;
        return Ok(false);
    }
    sqlx::query("UPDATE email_codes SET used_at = ? WHERE id = ?")
        .bind(now)
        .bind(id)
        .execute(&mut *connection)
        .await?;
    Ok(true)
}

/// Returns whether a string has the exact shape of an invitation token.
pub(crate) fn canonical_invitation_token(token: &str) -> bool {
    token.len() == 43
        && token
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
}

impl HostBackend for SqliteHostStore {
    fn has_accounts(&self) -> BoxFuture<'_, Result<bool, HostError>> {
        Box::pin(self.has_accounts())
    }
    fn create_account<'a>(
        &'a self,
        email: &'a str,
        display_name: &'a str,
        password_hash: &'a str,
        is_operator: bool,
        space_quota: u32,
    ) -> BoxFuture<'a, Result<HostAccount, HostError>> {
        Box::pin(self.create_account(email, display_name, password_hash, is_operator, space_quota))
    }
    fn create_local_account<'a>(
        &'a self,
        username: &'a str,
        display_name: &'a str,
        password_hash: &'a str,
        is_operator: bool,
        space_quota: u32,
    ) -> BoxFuture<'a, Result<HostAccount, HostError>> {
        Box::pin(self.create_local_account(
            username,
            display_name,
            password_hash,
            is_operator,
            space_quota,
        ))
    }
    fn claim_operator<'a>(
        &'a self,
        token_hash: &'a [u8; 32],
        email: &'a str,
        display_name: &'a str,
        password_hash: &'a str,
        space_quota: u32,
    ) -> BoxFuture<'a, Result<HostAccount, HostError>> {
        Box::pin(self.claim_operator(token_hash, email, display_name, password_hash, space_quota))
    }
    fn claim_local_operator<'a>(
        &'a self,
        token_hash: &'a [u8; 32],
        username: &'a str,
        display_name: &'a str,
        password_hash: &'a str,
        space_quota: u32,
    ) -> BoxFuture<'a, Result<HostAccount, HostError>> {
        Box::pin(self.claim_local_operator(
            token_hash,
            username,
            display_name,
            password_hash,
            space_quota,
        ))
    }
    fn setup_ready<'a>(&'a self, token_hash: &'a [u8; 32]) -> BoxFuture<'a, Result<(), HostError>> {
        Box::pin(self.setup_ready(token_hash))
    }
    fn account_by_email<'a>(
        &'a self,
        email: &'a str,
    ) -> BoxFuture<'a, Result<Option<(HostAccount, String)>, HostError>> {
        Box::pin(self.account_by_email(email))
    }
    fn account_by_username<'a>(
        &'a self,
        username: &'a str,
    ) -> BoxFuture<'a, Result<Option<(HostAccount, String)>, HostError>> {
        Box::pin(self.account_by_username(username))
    }
    fn create_email_code<'a>(
        &'a self,
        purpose: &'a str,
        email: &'a str,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<String, HostError>> {
        Box::pin(self.create_email_code(purpose, email, ttl))
    }
    fn consume_email_code<'a>(
        &'a self,
        purpose: &'a str,
        email: &'a str,
        code: &'a str,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.consume_email_code(purpose, email, code))
    }
    fn verify_account_email<'a>(
        &'a self,
        account_id: Id,
        email: &'a str,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<HostAccount>, HostError>> {
        Box::pin(self.verify_account_email(account_id, email, code))
    }
    fn check_email_code<'a>(
        &'a self,
        purpose: &'a str,
        email: &'a str,
        code: &'a str,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.check_email_code(purpose, email, code))
    }
    fn set_password_hash<'a>(
        &'a self,
        account_id: Id,
        password_hash: &'a str,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.set_password_hash(account_id, password_hash))
    }
    fn recover_password_offline<'a>(
        &'a self,
        account: Id,
        password_hash: &'a str,
    ) -> BoxFuture<'a, Result<Option<OfflineRecovery>, HostError>> {
        Box::pin(self.recover_password_offline(account, password_hash))
    }
    fn recover_authenticator_offline(
        &self,
        account: Id,
    ) -> BoxFuture<'_, Result<Option<OfflineRecovery>, HostError>> {
        Box::pin(self.recover_authenticator_offline(account))
    }

    fn account(&self, account: Id) -> BoxFuture<'_, Result<Option<HostAccount>, HostError>> {
        Box::pin(self.account(account))
    }
    fn operator_account(&self) -> BoxFuture<'_, Result<Option<HostAccount>, HostError>> {
        Box::pin(self.operator_account())
    }
    fn all_accounts(&self) -> BoxFuture<'_, Result<Vec<HostAccount>, HostError>> {
        Box::pin(self.all_accounts())
    }
    fn account_labels_by_ids<'a>(
        &'a self,
        ids: &'a [Id],
    ) -> BoxFuture<'a, Result<std::collections::HashMap<Id, String>, HostError>> {
        Box::pin(self.account_labels_by_ids(ids))
    }
    fn set_account_status<'a>(
        &'a self,
        id: Id,
        status: &'a str,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.set_account_status(id, status))
    }
    fn create_account_invitation(
        &self,
        created_by: Id,
        quota: u32,
        ttl: Duration,
    ) -> BoxFuture<'_, Result<(String, HostInvitation), HostError>> {
        Box::pin(self.create_account_invitation(created_by, quota, ttl))
    }
    fn list_account_invitations(&self) -> BoxFuture<'_, Result<Vec<HostInvitation>, HostError>> {
        Box::pin(self.list_account_invitations())
    }
    fn revoke_account_invitation(&self, id: Id) -> BoxFuture<'_, Result<bool, HostError>> {
        Box::pin(self.revoke_account_invitation(id))
    }
    fn live_invitation_quota<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<u32>, HostError>> {
        Box::pin(self.live_invitation_quota(token))
    }
    #[allow(clippy::too_many_arguments)]
    fn redeem_account_invitation<'a>(
        &'a self,
        token: &'a str,
        email: &'a str,
        display_name: &'a str,
        password_hash: &'a str,
        session_hash: &'a [u8; 32],
        email_code: Option<&'a str>,
        require_code: bool,
    ) -> BoxFuture<'a, Result<HostAccount, HostError>> {
        Box::pin(self.redeem_account_invitation(
            token,
            email,
            display_name,
            password_hash,
            session_hash,
            email_code,
            require_code,
        ))
    }
    fn accept_account_invitation<'a>(
        &'a self,
        token: &'a str,
        account_id: Id,
    ) -> BoxFuture<'a, Result<(HostAccount, bool), HostError>> {
        Box::pin(self.accept_account_invitation(token, account_id))
    }
    fn disable_account(&self, id: Id) -> BoxFuture<'_, Result<Vec<Id>, HostError>> {
        Box::pin(self.disable_account(id))
    }
    fn create_session_checked<'a>(
        &'a self,
        account: Id,
        password_hash: &'a str,
        expected_email: Option<&'a str>,
        kind: &'a str,
        name: &'a str,
        token_hash: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<HostSession, HostError>> {
        Box::pin(self.create_session_checked(
            account,
            password_hash,
            expected_email,
            kind,
            name,
            token_hash,
        ))
    }
    fn add_passkey<'a>(
        &'a self,
        account: Id,
        session: Id,
        credential_id: &'a [u8],
        passkey_json: &'a str,
        name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<super::HostPasskey, HostError>> {
        Box::pin(self.add_passkey(account, session, credential_id, passkey_json, name))
    }
    fn passkeys(&self, account: Id) -> BoxFuture<'_, Result<Vec<super::HostPasskey>, HostError>> {
        Box::pin(self.passkeys(account))
    }
    fn passkey_views(
        &self,
        account: Id,
        current_session: Id,
    ) -> BoxFuture<'_, Result<Vec<crate::passkey::PasskeyView>, HostError>> {
        Box::pin(self.passkey_views(account, current_session))
    }
    fn rename_passkey<'a>(
        &'a self,
        account: Id,
        session: Id,
        credential_id: &'a [u8],
        name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.rename_passkey(account, session, credential_id, name))
    }
    fn remove_passkey<'a>(
        &'a self,
        account: Id,
        credential_id: &'a [u8],
    ) -> BoxFuture<'a, Result<Option<SessionRevocation>, HostError>> {
        Box::pin(self.remove_passkey(account, credential_id))
    }
    fn finish_passkey_sign_in<'a>(
        &'a self,
        account: Id,
        credential_id: &'a [u8],
        kind: &'a str,
        name: &'a str,
        token_hash: &'a [u8; 32],
        update: super::HostPasskeyUpdate<'a>,
    ) -> BoxFuture<'a, Result<HostSession, HostError>> {
        Box::pin(self.finish_passkey_sign_in(
            account,
            credential_id,
            kind,
            name,
            token_hash,
            update,
        ))
    }
    fn authenticator(
        &self,
        account: Id,
    ) -> BoxFuture<'_, Result<Option<super::HostAuthenticator>, HostError>> {
        Box::pin(self.authenticator(account))
    }
    fn put_authenticator<'a>(
        &'a self,
        account: Id,
        sealed_seed: &'a [u8],
        updated_at: i64,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.put_authenticator(account, sealed_seed, updated_at))
    }
    fn confirm_authenticator<'a>(
        &'a self,
        account: Id,
        sealed_seed: &'a [u8],
        step: u64,
        updated_at: i64,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.confirm_authenticator(account, sealed_seed, step, updated_at))
    }
    fn remove_authenticator<'a>(
        &'a self,
        account: Id,
        sealed_seed: Option<&'a [u8]>,
        step: Option<u64>,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.remove_authenticator(account, sealed_seed, step))
    }
    fn has_authenticator(&self, account: Id) -> BoxFuture<'_, Result<bool, HostError>> {
        Box::pin(self.has_authenticator(account))
    }
    fn confirmed_authenticators(&self) -> BoxFuture<'_, Result<Vec<Id>, HostError>> {
        Box::pin(self.confirmed_authenticators())
    }
    fn finish_authenticator_sign_in<'a>(
        &'a self,
        account: Id,
        password_hash: &'a str,
        sealed_seed: &'a [u8],
        step: u64,
        expected_email: Option<&'a str>,
        kind: &'a str,
        name: &'a str,
        token_hash: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<HostSession, HostError>> {
        Box::pin(self.finish_authenticator_sign_in(
            account,
            password_hash,
            sealed_seed,
            step,
            expected_email,
            kind,
            name,
            token_hash,
        ))
    }
    fn consume_authenticator_step<'a>(
        &'a self,
        account: Id,
        sealed_seed: &'a [u8],
        step: u64,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.consume_authenticator_step(account, sealed_seed, step))
    }
    fn begin_device_login<'a>(
        &'a self,
        now: i64,
        client: &'a str,
        token_hash: &'a [u8; 32],
        poll_hash: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<super::DeviceLoginStart, HostError>> {
        Box::pin(self.begin_device_login(now, client, token_hash, poll_hash))
    }
    fn poll_device_login<'a>(
        &'a self,
        device: &'a str,
        secret: &'a str,
        now: i64,
    ) -> BoxFuture<'a, Result<Option<super::DeviceLoginState>, HostError>> {
        Box::pin(self.poll_device_login(device, secret, now))
    }
    fn preview_device_login<'a>(
        &'a self,
        code: &'a str,
        now: i64,
    ) -> BoxFuture<'a, Result<Option<super::DeviceLoginPreview>, HostError>> {
        Box::pin(self.preview_device_login(code, now))
    }
    fn approve_device_login<'a>(
        &'a self,
        code: &'a str,
        account: Id,
        now: i64,
    ) -> BoxFuture<'a, Result<Option<super::DeviceApproval>, HostError>> {
        Box::pin(self.approve_device_login(code, account, now))
    }
    fn device_approval<'a>(
        &'a self,
        code: &'a str,
        account: Id,
        now: i64,
    ) -> BoxFuture<'a, Result<Option<super::DeviceApproval>, HostError>> {
        Box::pin(self.device_approval(code, account, now))
    }
    fn deny_device_login<'a>(
        &'a self,
        code: &'a str,
        now: i64,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.deny_device_login(code, now))
    }
    fn create_session<'a>(
        &'a self,
        account: Id,
        kind: &'a str,
        name: &'a str,
        token_hash: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<HostSession, HostError>> {
        Box::pin(self.create_session(account, kind, name, token_hash))
    }
    fn authenticate<'a>(
        &'a self,
        token_hash: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<Option<(HostAccount, HostSession)>, HostError>> {
        Box::pin(self.authenticate(token_hash))
    }
    fn sessions_for(&self, account: Id) -> BoxFuture<'_, Result<Vec<HostSession>, HostError>> {
        Box::pin(self.sessions_for(account))
    }
    fn session_active(&self, session: Id) -> BoxFuture<'_, Result<bool, HostError>> {
        Box::pin(self.session_active(session))
    }

    fn live_space_sessions(&self, space_id: Id) -> BoxFuture<'_, Result<Vec<(Id, Id)>, HostError>> {
        Box::pin(self.live_space_sessions(space_id))
    }
    fn live_space_sessions_for_account(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, HostError>> {
        Box::pin(self.live_space_sessions_for_account(space_id, account_id))
    }
    fn host_session_account(
        &self,
        space_id: Id,
        host_session_id: Id,
    ) -> BoxFuture<'_, Result<Option<Id>, HostError>> {
        Box::pin(self.host_session_account(space_id, host_session_id))
    }
    fn space_session_account(
        &self,
        space_id: Id,
        host_session_id: Id,
    ) -> BoxFuture<'_, Result<Option<Id>, HostError>> {
        Box::pin(self.space_session_account(space_id, host_session_id))
    }
    fn space_member_present(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<bool, HostError>> {
        Box::pin(self.space_member_present(space_id, account_id))
    }
    fn space_member_active(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<bool, HostError>> {
        Box::pin(self.space_member_active(space_id, account_id))
    }
    fn member_active_by_subject<'a>(
        &'a self,
        space_id: Id,
        subject: &'a str,
    ) -> BoxFuture<'a, Result<Option<bool>, HostError>> {
        Box::pin(self.member_active_by_subject(space_id, subject))
    }
    fn account_by_space_subject<'a>(
        &'a self,
        space_id: Id,
        subject: &'a str,
    ) -> BoxFuture<'a, Result<Option<Id>, HostError>> {
        Box::pin(self.account_by_space_subject(space_id, subject))
    }
    fn accounts_by_space_subjects<'a>(
        &'a self,
        space_id: Id,
        subjects: &'a [&'a str],
    ) -> BoxFuture<'a, Result<HashMap<String, Id>, HostError>> {
        Box::pin(self.accounts_by_space_subjects(space_id, subjects))
    }
    fn spaces_by_subject<'a>(
        &'a self,
        subject: &'a str,
    ) -> BoxFuture<'a, Result<Vec<(Id, Id)>, HostError>> {
        Box::pin(self.spaces_by_subject(subject))
    }
    fn unbackfilled_space_member_accounts(
        &self,
        space_id: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, HostError>> {
        Box::pin(self.unbackfilled_space_member_accounts(space_id))
    }
    fn spaces_with_unbackfilled_subjects(&self) -> BoxFuture<'_, Result<Vec<Id>, HostError>> {
        Box::pin(self.spaces_with_unbackfilled_subjects())
    }
    fn set_space_member_subjects<'a>(
        &'a self,
        space_id: Id,
        subjects: &'a [(Id, String)],
    ) -> BoxFuture<'a, Result<usize, HostError>> {
        Box::pin(self.set_space_member_subjects(space_id, subjects))
    }
    fn pending_member_cleanup_generation(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<Option<i64>, HostError>> {
        Box::pin(self.pending_member_cleanup_generation(space_id, account_id))
    }
    fn space_membership_exists(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<bool, HostError>> {
        Box::pin(self.space_membership_exists(space_id, account_id))
    }
    fn revoke_session(
        &self,
        session: Id,
    ) -> BoxFuture<'_, Result<Option<SessionRevocation>, HostError>> {
        Box::pin(self.revoke_session(session))
    }
    fn revoke_session_for_account(
        &self,
        account: Id,
        session: Id,
    ) -> BoxFuture<'_, Result<Option<SessionRevocation>, HostError>> {
        Box::pin(self.revoke_session_for_account(account, session))
    }
    fn touch_session(&self, session: Id) -> BoxFuture<'_, Result<(), HostError>> {
        Box::pin(self.touch_session(session))
    }
    fn revoke_all(&self, account: Id) -> BoxFuture<'_, Result<(), HostError>> {
        Box::pin(self.revoke_all(account))
    }
    fn revoke_all_for_caller(
        &self,
        account: Id,
        caller: Id,
    ) -> BoxFuture<'_, Result<Option<SessionRevocation>, HostError>> {
        Box::pin(self.revoke_all_for_caller(account, caller))
    }
    fn account_password_hash(
        &self,
        account: Id,
    ) -> BoxFuture<'_, Result<Option<String>, HostError>> {
        Box::pin(self.account_password_hash(account))
    }
    fn set_password_and_revoke<'a>(
        &'a self,
        account: Id,
        caller: Id,
        expected_old_hash: &'a str,
        new_password_hash: &'a str,
    ) -> BoxFuture<'a, Result<Option<SessionRevocation>, HostError>> {
        Box::pin(self.set_password_and_revoke(
            account,
            caller,
            expected_old_hash,
            new_password_hash,
        ))
    }
    fn change_email<'a>(
        &'a self,
        account: Id,
        caller: Id,
        email: &'a str,
    ) -> BoxFuture<'a, Result<Option<(EmailChange, SessionRevocation)>, HostError>> {
        Box::pin(self.change_email(account, caller, email))
    }
    fn change_email_with_code<'a>(
        &'a self,
        account: Id,
        caller: Id,
        email: &'a str,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<(EmailChange, SessionRevocation)>, HostError>> {
        Box::pin(self.change_email_with_code(account, caller, email, code))
    }
    fn spaces_for_account(&self, account: Id) -> BoxFuture<'_, Result<Vec<HostSpace>, HostError>> {
        Box::pin(self.spaces_for_account(account))
    }
    fn leave_space(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<SpaceLeave, HostError>> {
        Box::pin(self.leave_space(space_id, account_id))
    }
    fn remove_space_member(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<SpaceLeave, HostError>> {
        Box::pin(self.remove_space_member(space_id, account_id))
    }
    fn complete_space_member_cleanup(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<(), HostError>> {
        Box::pin(self.complete_space_member_cleanup(space_id, account_id))
    }
    fn pending_space_member_cleanups(
        &self,
        space_id: Id,
    ) -> BoxFuture<'_, Result<Vec<(Id, i64)>, HostError>> {
        Box::pin(self.pending_space_member_cleanups(space_id))
    }
    fn spaces_with_pending_member_cleanups(&self) -> BoxFuture<'_, Result<Vec<Id>, HostError>> {
        Box::pin(self.spaces_with_pending_member_cleanups())
    }
    fn spaces_for_owner(&self, account: Id) -> BoxFuture<'_, Result<Vec<HostSpace>, HostError>> {
        Box::pin(self.spaces_for_owner(account))
    }
    fn space_membership(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<Option<String>, HostError>> {
        Box::pin(self.space_membership(space_id, account_id))
    }
    fn apply_space_directory<'a>(
        &'a self,
        space_id: Id,
        owner: Id,
        roles: &'a [(Id, &'a str)],
        operator_owner: Option<Id>,
        synced_seq: Option<Seq>,
    ) -> BoxFuture<'a, Result<(), HostError>> {
        Box::pin(self.apply_space_directory(space_id, owner, roles, operator_owner, synced_seq))
    }
    fn space_role(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<Option<String>, HostError>> {
        Box::pin(self.space_role(space_id, account_id))
    }
    fn space_members(
        &self,
        space_id: Id,
    ) -> BoxFuture<'_, Result<Vec<HostSpaceMember>, HostError>> {
        Box::pin(self.space_members(space_id))
    }
    fn space_member_accounts(&self, space_id: Id) -> BoxFuture<'_, Result<Vec<Id>, HostError>> {
        Box::pin(self.space_member_accounts(space_id))
    }
    fn ensure_space_member<'a>(
        &'a self,
        space_id: Id,
        account_id: Id,
        role: &'a str,
    ) -> BoxFuture<'a, Result<(), HostError>> {
        Box::pin(self.ensure_space_member(space_id, account_id, role))
    }
    fn create_space_invitation<'a>(
        &'a self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&'a str>,
        max_uses: u32,
    ) -> BoxFuture<'a, Result<(String, HostSpaceInvitation), HostError>> {
        Box::pin(self.create_space_invitation(created_by, space_id, ttl, label, max_uses))
    }
    #[allow(clippy::too_many_arguments)]
    fn create_space_invitation_idempotent<'a>(
        &'a self,
        created_by: Id,
        space_id: Id,
        ttl: Duration,
        label: Option<&'a str>,
        max_uses: u32,
        requested_id: Option<Id>,
        token_key: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<(Option<String>, HostSpaceInvitation), HostError>> {
        Box::pin(self.create_space_invitation_idempotent(
            created_by,
            space_id,
            ttl,
            label,
            max_uses,
            requested_id,
            token_key,
        ))
    }
    fn list_space_invitations(
        &self,
        space_id: Id,
    ) -> BoxFuture<'_, Result<Vec<HostSpaceInvitationSummary>, HostError>> {
        Box::pin(self.list_space_invitations(space_id))
    }
    fn revoke_space_invitation(
        &self,
        space_id: Id,
        invitation_id: Id,
    ) -> BoxFuture<'_, Result<bool, HostError>> {
        Box::pin(self.revoke_space_invitation(space_id, invitation_id))
    }
    fn space_invitation<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<HostSpaceInvitation>, HostError>> {
        Box::pin(self.space_invitation(token))
    }
    fn live_space_invitation<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<HostSpaceInvitation>, HostError>> {
        Box::pin(self.live_space_invitation(token))
    }
    fn space_invitation_used_by<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<Id>, HostError>> {
        Box::pin(self.space_invitation_used_by(token))
    }
    fn space_invitation_info<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<SpaceInvitationLookup>, HostError>> {
        Box::pin(self.space_invitation_info(token))
    }
    fn accept_space_invitation<'a>(
        &'a self,
        token: &'a str,
        account_id: Id,
    ) -> BoxFuture<'a, Result<(HostSpaceInvitation, bool), HostError>> {
        Box::pin(self.accept_space_invitation(token, account_id))
    }
    #[allow(clippy::too_many_arguments)]
    fn register_space_account<'a>(
        &'a self,
        token: &'a str,
        email: &'a str,
        display_name: &'a str,
        password_hash: &'a str,
        session_hash: &'a [u8; 32],
        email_code: Option<&'a str>,
        require_code: bool,
    ) -> BoxFuture<'a, Result<(HostAccount, HostSession, Id), HostError>> {
        Box::pin(self.register_space_account(
            token,
            email,
            display_name,
            password_hash,
            session_hash,
            email_code,
            require_code,
        ))
    }
    fn register_local_space_account<'a>(
        &'a self,
        token: &'a str,
        username: &'a str,
        display_name: &'a str,
        password_hash: &'a str,
        session_hash: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<(HostAccount, HostSession, Id), HostError>> {
        Box::pin(self.register_local_space_account(
            token,
            username,
            display_name,
            password_hash,
            session_hash,
        ))
    }
    #[allow(clippy::too_many_arguments)]
    fn create_open_account<'a>(
        &'a self,
        email: Option<&'a str>,
        username: Option<&'a str>,
        display_name: &'a str,
        password_hash: &'a str,
        space_quota: u32,
        email_verified: bool,
        session_hash: &'a [u8; 32],
        client_kind: &'a str,
        client_name: &'a str,
        email_otp: Option<(&'a str, &'a str)>,
    ) -> BoxFuture<'a, Result<(HostAccount, HostSession), HostError>> {
        Box::pin(self.create_open_account(
            email,
            username,
            display_name,
            password_hash,
            space_quota,
            email_verified,
            session_hash,
            client_kind,
            client_name,
            email_otp,
        ))
    }
    fn add_space_member(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> BoxFuture<'_, Result<bool, HostError>> {
        Box::pin(self.add_space_member(space_id, account_id))
    }
    fn mark_email_verified(&self, account_id: Id) -> BoxFuture<'_, Result<(), HostError>> {
        Box::pin(self.mark_email_verified(account_id))
    }
    fn mark_email_verified_for<'a>(
        &'a self,
        account_id: Id,
        email: &'a str,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.mark_email_verified_for(account_id, email))
    }
    fn space_by_address<'a>(
        &'a self,
        address: &'a str,
    ) -> BoxFuture<'a, Result<Option<HostSpace>, HostError>> {
        Box::pin(self.space_by_address(address))
    }
    fn addresses(&self) -> BoxFuture<'_, Result<Vec<String>, HostError>> {
        Box::pin(self.addresses())
    }
    fn all_spaces(&self) -> BoxFuture<'_, Result<Vec<HostSpace>, HostError>> {
        Box::pin(self.all_spaces())
    }

    fn all_space_rows(&self) -> BoxFuture<'_, Result<Vec<HostSpace>, HostError>> {
        Box::pin(self.all_space_rows())
    }
    fn spaces_by_status<'a>(
        &'a self,
        status: &'a str,
    ) -> BoxFuture<'a, Result<Vec<HostSpace>, HostError>> {
        Box::pin(self.spaces_by_status(status))
    }
    fn forget_space(&self, id: Id) -> BoxFuture<'_, Result<(), HostError>> {
        Box::pin(self.forget_space(id))
    }
    fn space(&self, id: Id) -> BoxFuture<'_, Result<Option<HostSpace>, HostError>> {
        Box::pin(self.space(id))
    }
    fn delete_space<'a>(
        &'a self,
        id: Id,
        owner: Id,
        expected_name: &'a str,
        now: i64,
    ) -> BoxFuture<'a, Result<HostSpace, HostError>> {
        Box::pin(self.delete_space(id, owner, expected_name, now))
    }
    fn restore_deleted_space(&self, id: Id) -> BoxFuture<'_, Result<HostSpace, HostError>> {
        Box::pin(self.restore_deleted_space(id))
    }
    fn release_sealed_address<'a>(
        &'a self,
        address: &'a str,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.release_sealed_address(address))
    }
    fn deleted_spaces(&self) -> BoxFuture<'_, Result<Vec<HostSpace>, HostError>> {
        Box::pin(self.deleted_spaces())
    }
    fn purge_deleted_spaces(
        &self,
        before: i64,
    ) -> BoxFuture<'_, Result<Vec<(Id, String)>, HostError>> {
        Box::pin(self.purge_deleted_spaces(before))
    }
    fn delete_space_row(&self, id: Id) -> BoxFuture<'_, Result<(), HostError>> {
        Box::pin(self.delete_space_row(id))
    }
    fn insert_space<'a>(
        &'a self,
        id: Id,
        address: &'a str,
        name: &'a str,
        owner: Id,
    ) -> BoxFuture<'a, Result<HostSpace, HostError>> {
        Box::pin(self.insert_space(id, address, name, owner))
    }
    fn reserve_space<'a>(
        &'a self,
        id: Id,
        address: &'a str,
        name: &'a str,
        owner: Id,
        quota: u32,
        deployment_max: Option<u32>,
    ) -> BoxFuture<'a, Result<HostSpace, HostError>> {
        Box::pin(self.reserve_space(id, address, name, owner, quota, deployment_max))
    }
    fn session_ids(&self, account: Id) -> BoxFuture<'_, Result<Vec<Id>, HostError>> {
        Box::pin(self.session_ids(account))
    }
    fn activate_space(&self, id: Id) -> BoxFuture<'_, Result<(), HostError>> {
        Box::pin(self.activate_space(id))
    }
    fn set_space_status<'a>(
        &'a self,
        id: Id,
        status: &'a str,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.set_space_status(id, status))
    }
    fn rename_space<'a>(
        &'a self,
        id: Id,
        owner: Id,
        name: &'a str,
    ) -> BoxFuture<'a, Result<(), HostError>> {
        Box::pin(self.rename_space(id, owner, name))
    }
    fn active_owned(&self, account: Id) -> BoxFuture<'_, Result<u32, HostError>> {
        Box::pin(self.active_owned(account))
    }
    fn create_handoff<'a>(
        &'a self,
        code_hash: &'a [u8; 32],
        space: Id,
        account: Id,
        host_session: Id,
        expires_at: i64,
    ) -> BoxFuture<'a, Result<(), HostError>> {
        Box::pin(self.create_handoff(code_hash, space, account, host_session, expires_at))
    }
    fn consume_handoff<'a>(
        &'a self,
        code_hash: &'a [u8; 32],
        space: Id,
    ) -> BoxFuture<'a, Result<Option<Handoff>, HostError>> {
        Box::pin(self.consume_handoff(code_hash, space))
    }
    fn issue_space_session(
        &self,
        space: Id,
        account: Id,
        host_session: Id,
    ) -> BoxFuture<'_, Result<String, HostError>> {
        Box::pin(self.issue_space_session(space, account, host_session))
    }
    fn issue_space_session_from_handoff<'a>(
        &'a self,
        space: Id,
        account: Id,
        host_session: Id,
        code_hash: &'a [u8; 32],
    ) -> BoxFuture<'a, Result<String, HostError>> {
        Box::pin(self.issue_space_session_from_handoff(space, account, host_session, code_hash))
    }
    fn resolve_space_session<'a>(
        &'a self,
        space: Id,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<SpaceSession>, HostError>> {
        Box::pin(self.resolve_space_session(space, token))
    }
    fn revoke_space_session(
        &self,
        space: Id,
        host_session: Id,
    ) -> BoxFuture<'_, Result<(), HostError>> {
        Box::pin(self.revoke_space_session(space, host_session))
    }
    fn create_operator_token<'a>(
        &'a self,
        token_hash: &'a [u8; 32],
        expires_at: i64,
    ) -> BoxFuture<'a, Result<(), HostError>> {
        Box::pin(self.create_operator_token(token_hash, expires_at))
    }
    fn address_free<'a>(&'a self, address: &'a str) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.address_free(address))
    }
    fn sealed_address<'a>(&'a self, address: &'a str) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.sealed_address(address))
    }
    fn deployment_config(&self) -> BoxFuture<'_, Result<super::HostDeploymentConfig, HostError>> {
        Box::pin(self.deployment_config())
    }
    fn set_deployment_config<'a>(
        &'a self,
        config: &'a super::HostDeploymentConfig,
    ) -> BoxFuture<'a, Result<(), HostError>> {
        Box::pin(self.set_deployment_config(config))
    }
    fn list_host_providers(
        &self,
    ) -> BoxFuture<'_, Result<Vec<super::HostProviderRecord>, HostError>> {
        Box::pin(self.list_host_providers())
    }
    fn host_provider(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<super::HostProviderRecord>, HostError>> {
        Box::pin(self.host_provider(id))
    }
    fn insert_host_provider_with_models<'a>(
        &'a self,
        provider: &'a super::HostProviderRecord,
        models: &'a [super::HostModelRecord],
        adopt_default_model: Option<Id>,
    ) -> BoxFuture<'a, Result<Option<Id>, HostError>> {
        Box::pin(self.insert_host_provider_with_models(provider, models, adopt_default_model))
    }
    fn delete_host_provider(&self, id: Id) -> BoxFuture<'_, Result<bool, HostError>> {
        Box::pin(self.delete_host_provider(id))
    }
    fn list_host_models(
        &self,
        provider_id: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<super::HostModelRecord>, HostError>> {
        Box::pin(self.list_host_models(provider_id))
    }
    fn host_model(
        &self,
        id: Id,
    ) -> BoxFuture<'_, Result<Option<super::HostModelRecord>, HostError>> {
        Box::pin(self.host_model(id))
    }
    fn update_host_model<'a>(
        &'a self,
        model: &'a super::HostModelRecord,
        default_update: super::HostDefaultModelUpdate,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.update_host_model(model, default_update))
    }
    fn space_credit(
        &self,
        space_id: Id,
    ) -> BoxFuture<'_, Result<Option<super::HostSpaceCreditRecord>, HostError>> {
        Box::pin(self.space_credit(space_id))
    }
    fn list_space_credits(
        &self,
    ) -> BoxFuture<'_, Result<Vec<super::HostSpaceCreditRecord>, HostError>> {
        Box::pin(self.list_space_credits())
    }
    fn list_space_credit_grants(
        &self,
        space_id: Id,
    ) -> BoxFuture<'_, Result<Vec<super::HostSpaceCreditGrant>, HostError>> {
        Box::pin(self.list_space_credit_grants(space_id))
    }
    fn grant_space_credit<'a>(
        &'a self,
        space_id: Id,
        amount_micro_usd: u64,
        note: Option<&'a str>,
        created_by: Id,
    ) -> BoxFuture<'a, Result<super::HostSpaceCreditRecord, HostError>> {
        Box::pin(self.grant_space_credit(space_id, amount_micro_usd, note, created_by))
    }
    fn revoke_space_credit<'a>(
        &'a self,
        space_id: Id,
        amount_micro_usd: u64,
        note: Option<&'a str>,
        created_by: Id,
    ) -> BoxFuture<'a, Result<super::HostSpaceCreditRecord, HostError>> {
        Box::pin(self.revoke_space_credit(space_id, amount_micro_usd, note, created_by))
    }
    fn set_space_credit_suspended(
        &self,
        space_id: Id,
        suspended: bool,
    ) -> BoxFuture<'_, Result<super::HostSpaceCreditRecord, HostError>> {
        Box::pin(self.set_space_credit_suspended(space_id, suspended))
    }
    fn grant_initial_credit_once(
        &self,
        account_id: Id,
        space_id: Id,
    ) -> BoxFuture<'_, Result<bool, HostError>> {
        Box::pin(self.grant_initial_credit_once(account_id, space_id))
    }
    fn record_deployment_usage<'a>(
        &'a self,
        debit: &'a crate::control_plane::seam::UsageDebit,
    ) -> BoxFuture<'a, Result<bool, HostError>> {
        Box::pin(self.record_deployment_usage(debit))
    }
    fn list_deployment_usage(
        &self,
        since_micros: Option<i64>,
        space_id: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<super::HostDeploymentUsageRow>, HostError>> {
        Box::pin(self.list_deployment_usage(since_micros, space_id))
    }
    fn record_host_compute_usage<'a>(
        &'a self,
        debit: &'a crate::control_plane::seam::ComputeUsageDebit,
    ) -> BoxFuture<'a, Result<super::HostSpaceCreditRecord, HostError>> {
        Box::pin(self.record_host_compute_usage(debit))
    }
    fn list_host_compute_usage(
        &self,
        since_micros: Option<i64>,
        space_id: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<super::HostComputeUsageRow>, HostError>> {
        Box::pin(self.list_host_compute_usage(since_micros, space_id))
    }
    fn list_host_compute_seconds(
        &self,
        space_id: Option<Id>,
    ) -> BoxFuture<'_, Result<Vec<(Id, u64)>, HostError>> {
        Box::pin(self.list_host_compute_seconds(space_id))
    }
}

impl HostBackendInternal for SqliteHostStore {
    fn set_subject_key(&self, key: [u8; 32]) {
        self.set_subject_key(key);
    }

    fn sync_and_depart_space_member_locked<'a>(
        &'a self,
        _lock: super::HostSpaceDirectoryLock,
        space_id: Id,
        owner: Id,
        roles: &'a [(Id, &'a str)],
        operator_owner: Option<Id>,
        synced_seq: Option<Seq>,
        caller_id: Option<Id>,
        target_id: Id,
        self_leave: bool,
    ) -> BoxFuture<'a, Result<super::DepartLockedOutcome, HostError>> {
        Box::pin(self.sync_and_depart_space_member_locked(
            space_id,
            owner,
            roles,
            operator_owner,
            synced_seq,
            caller_id,
            target_id,
            self_leave,
        ))
    }

    fn reset_password<'a>(
        &'a self,
        account_id: Id,
        email: &'a str,
        code: &'a str,
        password_hash: &'a str,
    ) -> BoxFuture<'a, Result<Option<SessionRevocation>, HostError>> {
        Box::pin(self.reset_password(account_id, email, code, password_hash))
    }
}

#[cfg(test)]
mod tests;
