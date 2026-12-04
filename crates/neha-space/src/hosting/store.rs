//! The deployment's own database: Accounts, Sessions, and the Space directory.
//!
//! This database is the hosting layer's authority. A Space never reads it; it
//! learns only the narrow facts a delegated session needs.

use std::path::Path;
use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::time::Timestamp;
use serde::Serialize;
use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqliteConnection, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Row, SqlitePool};
use thiserror::Error;

use crate::identity::{SESSION_AGE_TTL_SECS, SESSION_IDLE_TTL_SECS};

/// The file the deployment database lives in.
pub const DATABASE_FILE: &str = "host.db";

/// The schema version this build writes.
pub const SCHEMA_VERSION: i64 = 9;

/// How long a logically deleted Space remains restorable on disk.
pub const DELETED_SPACE_RETENTION: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// What can go wrong in the deployment database.
#[derive(Debug, Error)]
pub enum HostError {
    /// The database failed.
    #[error("host database error: {0}")]
    Database(#[from] sqlx::Error),
    /// A file could not be read or written.
    #[error("host file error: {0}")]
    Io(#[from] std::io::Error),
    /// The email is already used.
    #[error("that email is already registered")]
    EmailTaken,
    /// The email belongs to an Account that must sign in first.
    #[error("that email is already registered")]
    AccountExists,
    /// The Space address is already used.
    #[error("that Space address is taken")]
    AddressTaken,
    /// The requested Space does not exist.
    #[error("no such Space")]
    SpaceNotFound,
    /// The Space Owner cannot leave without an ownership transfer.
    #[error("the Space Owner cannot leave")]
    SpaceOwnerCannotLeave,
    /// The confirmation did not name the Space exactly.
    #[error("the Space name does not match")]
    ConfirmationMismatch,
    /// The Account is frozen.
    #[error("this Account is not active")]
    AccountDisabled,
    /// The Account has no Space left to create.
    #[error("this Account has no Space left to create")]
    Quota,
    /// The deployment has no Space capacity left.
    #[error("this deployment has no Space capacity left")]
    Capacity,
    /// The deployment already has its first Account.
    #[error("this deployment already has an account")]
    AlreadyInitialized,
    /// The setup token is not valid, used, or expired.
    #[error("the setup token is not valid or has expired")]
    Token,
    /// An Account invitation is not valid for this request.
    #[error("{0}")]
    Invitation(&'static str),
    /// A Space invitation has already been used or revoked.
    #[error("the invitation is no longer pending")]
    InvitationNotPending,
    /// A previous Membership still awaits Space-side cleanup.
    #[error("the previous Membership is still being cleaned up; try again")]
    MembershipCleanupPending,
    /// A value did not fit.
    #[error("{0}")]
    Invalid(String),
}

/// One account of the deployment.
#[derive(Clone, Debug, Serialize)]
pub struct HostAccount {
    /// The account identifier.
    pub id: Id,
    /// The address the User signs in with.
    pub email: String,
    /// Whether the Account has verified control of its email address.
    pub email_verified: bool,
    /// The name the Account shows.
    pub display_name: String,
    /// Whether the account runs the deployment.
    pub is_operator: bool,
    /// How many new Spaces the account may own.
    pub space_quota: u32,
    /// Whether the Account may sign in.
    pub status: String,
    /// When the account was made.
    pub created_at: i64,
}

impl HostAccount {
    fn from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Self, sqlx::Error> {
        let id: String = row.try_get("id")?;
        Ok(Self {
            id: id.parse().map_err(|_| sqlx::Error::RowNotFound)?,
            email: row.try_get("email")?,
            email_verified: row.try_get::<i64, _>("email_verified")? != 0,
            display_name: row.try_get("display_name")?,
            is_operator: row.try_get::<i64, _>("is_operator")? != 0,
            space_quota: u32::try_from(row.try_get::<i64, _>("space_quota")?).unwrap_or(0),
            status: row.try_get("status")?,
            created_at: row.try_get("created_at")?,
        })
    }
}

/// One Account invitation, without its bearer token.
#[derive(Clone, Debug, Serialize)]
pub struct HostInvitation {
    /// The invitation identifier.
    pub id: Id,
    /// The Space quota it grants.
    pub quota: u32,
    /// The Operator who made it.
    pub created_by: Id,
    /// When it was made.
    pub created_at: i64,
    /// When it stops being valid.
    pub expires_at: i64,
    /// When an Account consumed it.
    pub used_at: Option<i64>,
    /// The Account that consumed it.
    pub used_by: Option<Id>,
    /// Whether its lifetime has ended.
    pub expires: bool,
}

impl HostInvitation {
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

/// One signed-in client of the deployment.
#[derive(Clone, Debug)]
pub struct HostSession {
    /// The session identifier.
    pub id: Id,
    /// The account it signs in.
    pub account_id: Id,
    /// When it signed in.
    pub created_at: i64,
    /// When it last acted.
    pub last_seen: i64,
}

/// One Space in the deployment directory.
#[derive(Clone, Debug, Serialize)]
pub struct HostSpace {
    /// The immutable identifier.
    pub id: Id,
    /// The subdomain prefix.
    pub address: String,
    /// The name a person reads.
    pub name: String,
    /// The account that owns it.
    pub owner_account_id: Id,
    /// `creating`, `active`, `disabled`, or `deleted`.
    pub status: String,
    /// When it was made.
    pub created_at: i64,
    /// When it was deleted, or `None` while it is available.
    pub deleted_at: Option<i64>,
}

/// One active Member of a Space, with the Account facts its Owner may read.
#[derive(Clone, Debug, Serialize)]
pub struct HostSpaceMember {
    /// The Member's host Account.
    pub account_id: Id,
    /// The email the Member signs in with.
    pub email: String,
    /// The name the Member shows in this deployment.
    pub display_name: String,
    /// The Member's role in this Space.
    pub role: String,
    /// When this Membership began.
    pub joined_at: i64,
}

impl HostSpaceMember {
    fn from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Self, sqlx::Error> {
        let account_id: String = row.try_get("account_id")?;
        Ok(Self {
            account_id: account_id.parse().map_err(|_| sqlx::Error::RowNotFound)?,
            email: row.try_get("email")?,
            display_name: row.try_get("display_name")?,
            role: row.try_get("role")?,
            joined_at: row.try_get("joined_at")?,
        })
    }
}

/// One invitation to join a Space, without its token.
#[derive(Clone, Debug, Serialize)]
pub struct HostSpaceInvitation {
    /// The invitation identifier.
    pub id: Id,
    /// The Space it admits the Account to.
    pub space_id: Id,
    /// The Space Owner who made it.
    pub created_by: Id,
    /// When it was made.
    pub created_at: i64,
    /// When it stops being valid.
    pub expires_at: i64,
    /// When an Account consumed it.
    pub used_at: Option<i64>,
    /// The Account that consumed it.
    pub used_by: Option<Id>,
    /// When the Owner revoked it.
    pub revoked_at: Option<i64>,
}

/// The lifecycle of one Space invitation.
#[derive(Clone, Copy, Debug, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum SpaceInvitationStatus {
    /// Unused, unrevoked, and unexpired.
    Pending,
    /// Consumed by an Account.
    Used,
    /// Its lifetime ended before consumption.
    Expired,
    /// Withdrawn by the Space Owner.
    Revoked,
}

/// The Owner-facing metadata of one Space invitation, without its token.
#[derive(Clone, Debug, Serialize)]
pub struct HostSpaceInvitationSummary {
    /// The invitation identifier.
    pub id: Id,
    /// The Space Owner who made it.
    pub created_by: Id,
    /// When it was made.
    pub created_at: i64,
    /// When it stops being valid.
    pub expires_at: i64,
    /// When an Account consumed it.
    pub used_at: Option<i64>,
    /// When the Owner revoked it.
    pub revoked_at: Option<i64>,
    /// The invitation's current lifecycle.
    pub status: SpaceInvitationStatus,
}

impl HostSpaceInvitation {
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
        })
    }

    fn status(&self, now: i64) -> SpaceInvitationStatus {
        if self.revoked_at.is_some() {
            SpaceInvitationStatus::Revoked
        } else if self.used_at.is_some() {
            SpaceInvitationStatus::Used
        } else if self.expires_at <= now {
            SpaceInvitationStatus::Expired
        } else {
            SpaceInvitationStatus::Pending
        }
    }
}

impl HostSpace {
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
        })
    }
}

/// A credential one Space issued for a host session.
#[derive(Clone, Debug)]
pub struct SpaceSession {
    /// The Space it belongs to.
    pub space_id: Id,
    /// The account it signs in.
    pub account_id: Id,
    /// The host session that admitted it.
    pub host_session_id: Id,
}

/// The authoritative result of one Member leaving a Space.
#[derive(Clone, Debug)]
pub struct SpaceLeave {
    /// The Space the Member left.
    pub space: HostSpace,
    /// The root Sessions whose Space credentials were removed.
    pub host_sessions: Vec<Id>,
    /// The Membership generation this leave closes. It changes on every
    /// re-invitation and keys the Space-side idempotent cleanup commands.
    pub generation: i64,
    /// Whether the Space-side cleanup had already completed.
    pub cleaned: bool,
}

/// A handoff the root domain made for one Space.
#[derive(Clone, Debug)]
pub struct Handoff {
    /// The account the handoff admits.
    pub account_id: Id,
    /// The host session behind it.
    pub host_session_id: Id,
}

/// The deployment's accounts, sessions, and Space directory.
pub struct HostStore {
    pool: SqlitePool,
}

impl HostStore {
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

        Ok(Self { pool })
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
            return Err(HostError::Invalid(
                "a display name is 1 to 64 characters".to_owned(),
            ));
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
            email,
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
            return Err(HostError::Invalid(
                "a display name is 1 to 64 characters".to_owned(),
            ));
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
                email: email.clone(),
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
            sqlx::query("UPDATE accounts SET email_verified = 1 WHERE id = ?")
                .bind(account_id.to_string())
                .execute(&mut *transaction)
                .await?;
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
    /// transaction, returning exactly the root Session ids it removed.
    pub(crate) async fn reset_password(
        &self,
        account_id: Id,
        email: &str,
        code: &str,
        password_hash: &str,
    ) -> Result<Option<Vec<Id>>, HostError> {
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
                || !verify_code_tx(&mut transaction, "reset", &email, code, now).await?
            {
                return Ok(None);
            }
            let updated = sqlx::query("UPDATE accounts SET password_hash = ? WHERE id = ?")
                .bind(password_hash)
                .bind(account_id.to_string())
                .execute(&mut *transaction)
                .await?;
            if updated.rows_affected() == 0 {
                return Ok(None);
            }
            let rows =
                sqlx::query_scalar::<_, String>("SELECT id FROM sessions WHERE account_id = ?")
                    .bind(account_id.to_string())
                    .fetch_all(&mut *transaction)
                    .await?;
            let mut revoked = Vec::with_capacity(rows.len());
            for id in rows {
                revoked.push(
                    id.parse()
                        .map_err(|_| HostError::Invalid("bad session id".to_owned()))?,
                );
            }
            sqlx::query("DELETE FROM space_sessions WHERE account_id = ?")
                .bind(account_id.to_string())
                .execute(&mut *transaction)
                .await?;
            sqlx::query("DELETE FROM sessions WHERE account_id = ?")
                .bind(account_id.to_string())
                .execute(&mut *transaction)
                .await?;
            Ok(Some(revoked))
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
        HostStore::validate_signup(email, display_name)?;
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
                email,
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

    /// Stores one host session only if the Account's password did not change.
    pub async fn create_session_checked(
        &self,
        account: Id,
        password_hash: &str,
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
                           WHERE id = ? AND status = 'active' AND password_hash = ?)",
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
        .execute(&self.pool)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(HostError::AccountDisabled);
        }
        Ok(HostSession {
            id,
            account_id: account,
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
            "SELECT a.id, a.email, a.display_name, a.password_hash, a.is_operator, \
                    a.space_quota, a.status, a.email_verified, a.created_at, \
                    s.id AS session_id, s.created_at AS session_created_at, \
                    s.last_seen AS session_last_seen \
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
    pub async fn revoke_session(&self, session: Id) -> Result<(), HostError> {
        sqlx::query("DELETE FROM sessions WHERE id = ?")
            .bind(session.to_string())
            .execute(&self.pool)
            .await?;
        sqlx::query("DELETE FROM space_sessions WHERE host_session_id = ?")
            .bind(session.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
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
        sqlx::query("DELETE FROM space_sessions WHERE account_id = ?")
            .bind(account.to_string())
            .execute(&self.pool)
            .await?;
        sqlx::query("DELETE FROM sessions WHERE account_id = ?")
            .bind(account.to_string())
            .execute(&self.pool)
            .await?;
        Ok(())
    }

    /// Ends every session of an account when the caller still holds one, and
    /// returns exactly the identifiers this transaction removed.
    pub async fn revoke_all_for_caller(
        &self,
        account: Id,
        caller: Id,
    ) -> Result<Option<Vec<Id>>, HostError> {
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
            let rows = sqlx::query("SELECT id FROM sessions WHERE account_id = ?")
                .bind(account.to_string())
                .fetch_all(&mut *connection)
                .await?;
            let mut revoked = Vec::with_capacity(rows.len());
            for row in &rows {
                let id: String = row.try_get("id")?;
                revoked.push(
                    id.parse()
                        .map_err(|_| HostError::Invalid("bad session id".to_owned()))?,
                );
            }
            sqlx::query("DELETE FROM space_sessions WHERE account_id = ?")
                .bind(account.to_string())
                .execute(&mut *connection)
                .await?;
            sqlx::query("DELETE FROM sessions WHERE account_id = ?")
                .bind(account.to_string())
                .execute(&mut *connection)
                .await?;
            Ok(Some(revoked))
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

    /// Returns the active or disabled Spaces one Account belongs to, newest
    /// first. The Owner remains a member of Spaces created before Memberships
    /// were stored explicitly.
    pub async fn spaces_for_account(&self, account: Id) -> Result<Vec<HostSpace>, HostError> {
        let rows = sqlx::query(
            "SELECT s.id, s.address, s.name, s.owner_account_id, s.status, s.created_at, \
                    s.deleted_at FROM spaces s \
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
        let connection = &mut *transaction;
        let result = async {
            let row = sqlx::query(spaces_query("WHERE id = ?"))
                .bind(space_id.to_string())
                .fetch_optional(&mut *connection)
                .await?
                .ok_or(HostError::SpaceNotFound)?;
            let space = HostSpace::from_row(&row)?;
            if space.deleted_at.is_some() || !matches!(space.status.as_str(), "active" | "disabled")
            {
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
        .await;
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
    /// Space Record. Only roles and the Owner change; an existing Membership
    /// row keeps its joined time and left state.
    pub async fn apply_space_directory(
        &self,
        space_id: Id,
        owner: Id,
        roles: &[(Id, &str)],
    ) -> Result<(), HostError> {
        let mut transaction = self.pool.begin().await?;
        sqlx::query("UPDATE spaces SET owner_account_id = ? WHERE id = ?")
            .bind(owner.to_string())
            .bind(space_id.to_string())
            .execute(&mut *transaction)
            .await?;
        for (account, role) in roles {
            if !matches!(*role, "owner" | "admin" | "member") {
                return Err(HostError::Invalid("unknown Space role".to_owned()));
            }
            sqlx::query(
                "INSERT INTO space_members (space_id, account_id, role, created_at) \
                 VALUES (?, ?, ?, ?) ON CONFLICT(space_id, account_id) \
                 DO UPDATE SET role = excluded.role",
            )
            .bind(space_id.to_string())
            .bind(account.to_string())
            .bind(*role)
            .bind(Timestamp::now().as_microseconds())
            .execute(&mut *transaction)
            .await?;
        }
        transaction.commit().await?;
        Ok(())
    }

    /// Returns the cached role of one Account in one Space. The Owner row is
    /// authoritative when the explicit Membership row is absent.
    pub async fn space_role(
        &self,
        space_id: Id,
        account_id: Id,
    ) -> Result<Option<String>, HostError> {
        let role: Option<String> = sqlx::query_scalar(
            "SELECT CASE WHEN s.owner_account_id = ? THEN 'owner' ELSE m.role END \
             FROM spaces s LEFT JOIN space_members m \
               ON m.space_id = s.id AND m.account_id = ? AND m.left_at IS NULL \
             WHERE s.id = ?",
        )
        .bind(account_id.to_string())
        .bind(account_id.to_string())
        .bind(space_id.to_string())
        .fetch_optional(&self.pool)
        .await?;
        Ok(role)
    }

    /// Returns the active Members of one Space, Owner first. The Owner fallback
    /// keeps Spaces made before explicit Memberships readable.
    pub async fn space_members(&self, space_id: Id) -> Result<Vec<HostSpaceMember>, HostError> {
        let rows = sqlx::query(
            "WITH members AS (\
                 SELECT m.account_id, m.role, m.created_at AS joined_at, s.owner_account_id \
                 FROM space_members m JOIN spaces s ON s.id = m.space_id \
                 WHERE m.space_id = ? AND m.left_at IS NULL \
                 UNION ALL \
                 SELECT s.owner_account_id, 'owner', s.created_at, s.owner_account_id \
                 FROM spaces s \
                 WHERE s.id = ? AND NOT EXISTS (\
                       SELECT 1 FROM space_members m \
                       WHERE m.space_id = s.id AND m.account_id = s.owner_account_id \
                         AND m.left_at IS NULL)) \
             SELECT members.account_id, a.email, a.display_name, members.role, members.joined_at \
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
        sqlx::query(
            "INSERT INTO space_members (space_id, account_id, role, created_at) \
             VALUES (?, ?, ?, ?) ON CONFLICT(space_id, account_id) DO NOTHING",
        )
        .bind(space_id.to_string())
        .bind(account_id.to_string())
        .bind(role)
        .bind(Timestamp::now().as_microseconds())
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
    ) -> Result<(String, HostSpaceInvitation), HostError> {
        let token = random_token();
        let token_hash = hash_token(&token);
        let id = Id::new();
        let created_at = Timestamp::now().as_microseconds();
        let expires_at = created_at
            .checked_add(i64::try_from(ttl.as_micros()).unwrap_or(i64::MAX))
            .ok_or_else(|| HostError::Invitation("the invitation lifetime is too long"))?;
        let inserted = sqlx::query(
            "INSERT INTO space_invitations \
             (id, token_hash, space_id, created_by, created_at, expires_at, revoked_at) \
             SELECT ?, ?, ?, ?, ?, ?, NULL \
             WHERE EXISTS (SELECT 1 FROM spaces s WHERE s.id = ? AND (s.owner_account_id = ? \
                   OR EXISTS (SELECT 1 FROM space_members m WHERE m.space_id = s.id \
                         AND m.account_id = ? AND m.left_at IS NULL \
                         AND m.role IN ('owner', 'admin'))))",
        )
        .bind(id.to_string())
        .bind(token_hash.as_slice())
        .bind(space_id.to_string())
        .bind(created_by.to_string())
        .bind(created_at)
        .bind(expires_at)
        .bind(space_id.to_string())
        .bind(created_by.to_string())
        .bind(created_by.to_string())
        .execute(&self.pool)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(HostError::Invitation("the Space is no longer available"));
        }

        Ok((
            token,
            HostSpaceInvitation {
                id,
                space_id,
                created_by,
                created_at,
                expires_at,
                used_at: None,
                used_by: None,
                revoked_at: None,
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
                Ok(HostSpaceInvitationSummary {
                    id: invitation.id,
                    created_by: invitation.created_by,
                    created_at: invitation.created_at,
                    expires_at: invitation.expires_at,
                    used_at: invitation.used_at,
                    revoked_at: invitation.revoked_at,
                    status: invitation.status(now),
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
                     i.used_by, i.revoked_at FROM space_invitations i \
             JOIN spaces s ON s.id = i.space_id AND s.status = 'active' \
             WHERE i.token_hash = ? AND i.used_at IS NULL AND i.revoked_at IS NULL \
                   AND i.expires_at > ?",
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
            if invitation.used_at.is_some() {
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
            sqlx::query(
                "INSERT INTO space_members (space_id, account_id, role, created_at) \
                 VALUES (?, ?, 'member', ?) \
                 ON CONFLICT(space_id, account_id) DO UPDATE SET \
                      role = 'member', created_at = excluded.created_at, \
                      left_at = NULL, cleanup_completed_at = NULL",
            )
            .bind(invitation.space_id.to_string())
            .bind(account_id.to_string())
            .bind(now)
            .execute(&mut *connection)
            .await?;
            let consumed = sqlx::query(
                "UPDATE space_invitations SET used_at = ?, used_by = ? \
                 WHERE token_hash = ? AND used_at IS NULL AND revoked_at IS NULL \
                       AND expires_at > ?",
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
            invitation.used_at = Some(now);
            invitation.used_by = Some(account_id);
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
        HostStore::validate_signup(email, display_name)?;
        let email = normalize_email(email)?;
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
            if invitation.used_at.is_some() || invitation.expires_at <= now {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let existing: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM accounts WHERE email = ?")
                    .bind(&email)
                    .fetch_optional(&mut *connection)
                    .await?;
            if existing.is_some() {
                return Err(HostError::AccountExists);
            }
            if require_code
                && !verify_code_tx(
                    &mut *connection,
                    &space_invitation_code_purpose(invitation.id),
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
                 VALUES (?, ?, ?, ?, 0, 0, ?, ?)",
            )
            .bind(id.to_string())
            .bind(&email)
            .bind(display_name)
            .bind(password_hash)
            .bind(i64::from(require_code))
            .bind(now)
            .execute(&mut *connection)
            .await;
            match inserted {
                Ok(_) => {}
                Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                    return Err(HostError::AccountExists);
                }
                Err(error) => return Err(error.into()),
            }
            sqlx::query(
                "INSERT INTO space_members (space_id, account_id, role, created_at) \
                 VALUES (?, ?, 'member', ?)",
            )
            .bind(invitation.space_id.to_string())
            .bind(id.to_string())
            .bind(now)
            .execute(&mut *connection)
            .await?;
            let consumed = sqlx::query(
                "UPDATE space_invitations SET used_at = ?, used_by = ? \
                 WHERE token_hash = ? AND used_at IS NULL AND revoked_at IS NULL \
                       AND expires_at > ?",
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
                "UPDATE spaces SET status = 'deleted', deleted_at = ? \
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
                "UPDATE spaces SET status = 'active', deleted_at = NULL \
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
            sqlx::query(
                "INSERT INTO space_members (space_id, account_id, role, created_at) \
                 VALUES (?, ?, 'owner', ?)",
            )
            .bind(id.to_string())
            .bind(owner.to_string())
            .bind(created_at)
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
            sqlx::query(
                "INSERT INTO space_members (space_id, account_id, role, created_at) \
                 VALUES (?, ?, 'owner', ?)",
            )
            .bind(id.to_string())
            .bind(owner.to_string())
            .bind(created_at)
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

    /// Stores a Space credential for one host session, returning its token.
    pub async fn issue_space_session(
        &self,
        space: Id,
        account: Id,
        host_session: Id,
    ) -> Result<String, HostError> {
        let token = random_token();
        let token_hash = hash_token(&token);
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
        .execute(&self.pool)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(HostError::SpaceNotFound);
        }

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
        .execute(&self.pool)
        .await?;
        if inserted.rows_affected() == 0 {
            return Err(HostError::SpaceNotFound);
        }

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

    /// Checks the fields a first Operator supplies before a token is spent.
    pub fn validate_signup(email: &str, display_name: &str) -> Result<(), HostError> {
        normalize_email(email)?;
        let display_name = display_name.trim();
        if display_name.is_empty() || display_name.chars().count() > 64 {
            return Err(HostError::Invalid(
                "a display name is 1 to 64 characters".to_owned(),
            ));
        }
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
const ACCOUNT_COLUMNS: &str = "id, email, display_name, password_hash, is_operator, \
     space_quota, status, email_verified, created_at";

/// The columns every `HostSpace` read expects.
const SPACE_COLUMNS: &str = "id, address, name, owner_account_id, status, created_at, deleted_at";

/// The columns every `HostSpaceInvitation` read expects.
const SPACE_INVITATION_COLUMNS: &str =
    "id, space_id, created_by, created_at, expires_at, used_at, used_by, revoked_at";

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
        return Ok(());
    }
    let mut transaction = pool.begin().await?;
    if version == 0 {
        // A new database writes the current schema directly.
        for statement in SCHEMA {
            sqlx::query(statement).execute(&mut *transaction).await?;
        }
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
    }
    sqlx::query(sqlx::AssertSqlSafe(format!(
        "PRAGMA user_version = {SCHEMA_VERSION}"
    )))
    .execute(&mut *transaction)
    .await?;
    transaction.commit().await?;

    Ok(())
}

const SCHEMA: [&str; 15] = [
    "CREATE TABLE IF NOT EXISTS accounts (\
        id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, \
        display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
        is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
        status TEXT NOT NULL DEFAULT 'active', email_verified INTEGER NOT NULL DEFAULT 0, \
        created_at INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS sessions (\
        id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
        account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
        created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL)",
    "CREATE TABLE IF NOT EXISTS spaces (\
         id TEXT PRIMARY KEY, address TEXT NOT NULL UNIQUE, \
         name TEXT NOT NULL, owner_account_id TEXT NOT NULL, \
         status TEXT NOT NULL, created_at INTEGER NOT NULL, deleted_at INTEGER)",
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
         left_at INTEGER, cleanup_completed_at INTEGER, \
         PRIMARY KEY(space_id, account_id))",
    "CREATE TABLE IF NOT EXISTS space_invitations (\
         id TEXT PRIMARY KEY, token_hash BLOB UNIQUE, space_id TEXT, created_by TEXT, \
         created_at INTEGER, expires_at INTEGER, used_at INTEGER, used_by TEXT, \
         revoked_at INTEGER)",
    "CREATE INDEX IF NOT EXISTS spaces_owner ON spaces(owner_account_id, status)",
    "CREATE INDEX IF NOT EXISTS email_codes_purpose_email ON email_codes(purpose, email)",
    "CREATE INDEX IF NOT EXISTS space_members_account ON space_members(account_id, space_id)",
    "CREATE INDEX IF NOT EXISTS space_invitations_space \
     ON space_invitations(space_id, used_at, expires_at)",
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

/// Normalizes and checks an email address.
pub(crate) fn normalize_email(email: &str) -> Result<String, HostError> {
    let email = email.trim().to_ascii_lowercase();
    if email.len() > 254
        || !email.contains('@')
        || email.starts_with('@')
        || email.ends_with('@')
        || email.chars().any(char::is_whitespace)
    {
        return Err(HostError::Invalid(
            "enter an email address, such as you@example.com".to_owned(),
        ));
    }
    Ok(email)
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

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{HostError, HostStore};

    #[tokio::test]
    async fn a_v1_database_gains_account_status_and_invitations() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let host = directory.path().join("host");
        std::fs::create_dir_all(&host).expect("a host directory");
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(host.join("host.db"))
            .create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("a v1 database");
        sqlx::query(
            "CREATE TABLE accounts (\
                 id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, \
                 display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
                 is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
                 created_at INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .expect("the v1 schema");
        let id = neha::id::Id::new();
        sqlx::query(
            "INSERT INTO accounts \
             (id, email, display_name, password_hash, is_operator, space_quota, created_at) \
             VALUES (?, 'owner@example.com', 'Owner', 'hash', 1, 3, 1)",
        )
        .bind(id.to_string())
        .execute(&pool)
        .await
        .expect("an existing Account");
        sqlx::query("PRAGMA user_version = 1")
            .execute(&pool)
            .await
            .expect("the v1 version");
        pool.close().await;

        let store = HostStore::open(directory.path())
            .await
            .expect("the migrated store");
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&store.pool)
            .await
            .expect("the schema version");
        assert_eq!(version, super::SCHEMA_VERSION);
        let account = store
            .account(id)
            .await
            .expect("the Account")
            .expect("the Account");
        assert_eq!(account.email, "owner@example.com");
        assert!(account.is_operator);
        assert_eq!(account.space_quota, 3);
        assert_eq!(account.status, "active");
        assert!(!account.email_verified);
        let (_token, invitation) = store
            .create_account_invitation(id, 5, std::time::Duration::from_secs(60))
            .await
            .expect("an invitation in the migrated database");
        assert_eq!(invitation.quota, 5);
    }

    #[tokio::test]
    async fn a_v2_database_gains_account_status_and_keeps_sessions() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let host = directory.path().join("host");
        std::fs::create_dir_all(&host).expect("a host directory");
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(host.join("host.db"))
            .create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("a v2 database");
        sqlx::query(
            "CREATE TABLE accounts (\
                 id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, \
                 display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
                 is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
                 created_at INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .expect("the v2 Accounts table");
        sqlx::query(
            "CREATE TABLE sessions (\
                 id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
                 account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
                 created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .expect("the v2 Sessions table");
        let account_id = neha::id::Id::new();
        let session_id = neha::id::Id::new();
        let token_hash = [7_u8; 32];
        let now = neha::time::Timestamp::now().as_microseconds();
        sqlx::query(
            "INSERT INTO accounts \
             (id, email, display_name, password_hash, is_operator, space_quota, created_at) \
             VALUES (?, 'member@example.com', 'Member', 'hash', 0, 2, ?)",
        )
        .bind(account_id.to_string())
        .bind(now)
        .execute(&pool)
        .await
        .expect("an existing Account");
        sqlx::query(
            "INSERT INTO sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen) \
             VALUES (?, ?, ?, 'browser', '', ?, ?)",
        )
        .bind(session_id.to_string())
        .bind(token_hash.as_slice())
        .bind(account_id.to_string())
        .bind(now)
        .bind(now)
        .execute(&pool)
        .await
        .expect("an existing Session");
        sqlx::query("PRAGMA user_version = 2")
            .execute(&pool)
            .await
            .expect("the v2 version");
        pool.close().await;

        let store = HostStore::open(directory.path())
            .await
            .expect("the migrated store");
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&store.pool)
            .await
            .expect("the schema version");
        assert_eq!(version, super::SCHEMA_VERSION);
        let (account, session) = store
            .authenticate(&token_hash)
            .await
            .expect("the migrated Session")
            .expect("the live Session");
        assert_eq!(account.id, account_id);
        assert_eq!(account.status, "active");
        assert!(!account.email_verified);
        assert_eq!(session.id, session_id);
        assert_eq!(
            store.session_ids(account_id).await.expect("sessions"),
            [session_id]
        );
    }

    #[tokio::test]
    async fn a_v3_database_gains_email_codes_and_keeps_accounts_and_sessions() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let host = directory.path().join("host");
        std::fs::create_dir_all(&host).expect("a host directory");
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(host.join("host.db"))
            .create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("a v3 database");
        sqlx::query(
            "CREATE TABLE accounts (\
                 id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, \
                 display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
                 is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
                 status TEXT NOT NULL DEFAULT 'active', created_at INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .expect("the v3 Accounts table");
        sqlx::query(
            "CREATE TABLE sessions (\
                 id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
                 account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
                 created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .expect("the v3 Sessions table");
        let account_id = neha::id::Id::new();
        let session_id = neha::id::Id::new();
        let token_hash = [9_u8; 32];
        let now = neha::time::Timestamp::now().as_microseconds();
        sqlx::query(
            "INSERT INTO accounts \
             (id, email, display_name, password_hash, is_operator, space_quota, created_at) \
             VALUES (?, 'member@example.com', 'Member', 'hash', 0, 2, ?)",
        )
        .bind(account_id.to_string())
        .bind(now)
        .execute(&pool)
        .await
        .expect("an existing Account");
        sqlx::query(
            "INSERT INTO sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen) \
             VALUES (?, ?, ?, 'browser', '', ?, ?)",
        )
        .bind(session_id.to_string())
        .bind(token_hash.as_slice())
        .bind(account_id.to_string())
        .bind(now)
        .bind(now)
        .execute(&pool)
        .await
        .expect("an existing Session");
        sqlx::query("PRAGMA user_version = 3")
            .execute(&pool)
            .await
            .expect("the v3 version");
        pool.close().await;

        let store = HostStore::open(directory.path())
            .await
            .expect("the migrated store");
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&store.pool)
            .await
            .expect("the schema version");
        assert_eq!(version, super::SCHEMA_VERSION);
        let (account, session) = store
            .authenticate(&token_hash)
            .await
            .expect("the migrated Session")
            .expect("the live Session");
        assert_eq!(account.id, account_id);
        assert!(!account.email_verified);
        assert_eq!(session.id, session_id);
        let code = store
            .create_email_code("reset", "member@example.com", Duration::from_secs(60))
            .await
            .expect("an email code in the migrated database");
        assert!(
            store
                .consume_email_code("reset", "member@example.com", &code)
                .await
                .expect("the email code")
        );
    }

    #[tokio::test]
    async fn a_v4_database_gains_email_verification_and_keeps_accounts_and_sessions() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let host = directory.path().join("host");
        std::fs::create_dir_all(&host).expect("a host directory");
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(host.join("host.db"))
            .create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("a v4 database");
        sqlx::query(
            "CREATE TABLE accounts (\
                 id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, \
                 display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
                 is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
                 status TEXT NOT NULL DEFAULT 'active', created_at INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .expect("the v4 Accounts table");
        sqlx::query(
            "CREATE TABLE sessions (\
                 id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
                 account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
                 created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .expect("the v4 Sessions table");
        let account_id = neha::id::Id::new();
        let session_id = neha::id::Id::new();
        let token_hash = [11_u8; 32];
        let now = neha::time::Timestamp::now().as_microseconds();
        sqlx::query(
            "INSERT INTO accounts \
             (id, email, display_name, password_hash, is_operator, space_quota, created_at) \
             VALUES (?, 'member@example.com', 'Member', 'hash', 0, 2, ?)",
        )
        .bind(account_id.to_string())
        .bind(now)
        .execute(&pool)
        .await
        .expect("an existing Account");
        sqlx::query(
            "INSERT INTO sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen) \
             VALUES (?, ?, ?, 'browser', '', ?, ?)",
        )
        .bind(session_id.to_string())
        .bind(token_hash.as_slice())
        .bind(account_id.to_string())
        .bind(now)
        .bind(now)
        .execute(&pool)
        .await
        .expect("an existing Session");
        sqlx::query("PRAGMA user_version = 4")
            .execute(&pool)
            .await
            .expect("the v4 version");
        pool.close().await;

        let store = HostStore::open(directory.path())
            .await
            .expect("the migrated store");
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&store.pool)
            .await
            .expect("the schema version");
        assert_eq!(version, super::SCHEMA_VERSION);
        let (account, session) = store
            .authenticate(&token_hash)
            .await
            .expect("the migrated Session")
            .expect("the live Session");
        assert_eq!(account.id, account_id);
        assert_eq!(account.status, "active");
        assert!(!account.email_verified);
        assert_eq!(session.id, session_id);
    }

    #[tokio::test]
    async fn a_v5_database_gains_memberships_and_invitations_without_losing_sessions() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let host = directory.path().join("host");
        std::fs::create_dir_all(&host).expect("a host directory");
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(host.join("host.db"))
            .create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("a v5 database");
        sqlx::query(
            "CREATE TABLE accounts (\
                 id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, \
                 display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
                 is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
                 status TEXT NOT NULL DEFAULT 'active', \
                 email_verified INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .expect("the v5 Accounts table");
        sqlx::query(
            "CREATE TABLE sessions (\
                 id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
                 account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
                 created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .expect("the v5 Sessions table");
        sqlx::query(
            "CREATE TABLE spaces (\
                 id TEXT PRIMARY KEY, address TEXT NOT NULL UNIQUE, \
                 name TEXT NOT NULL, owner_account_id TEXT NOT NULL, \
                 status TEXT NOT NULL, created_at INTEGER NOT NULL, deleted_at INTEGER)",
        )
        .execute(&pool)
        .await
        .expect("the v5 Spaces table");
        let account_id = neha::id::Id::new();
        let session_id = neha::id::Id::new();
        let space_id = neha::id::Id::new();
        let token_hash = [13_u8; 32];
        let now = neha::time::Timestamp::now().as_microseconds();
        sqlx::query(
            "INSERT INTO accounts \
             (id, email, display_name, password_hash, is_operator, space_quota, created_at) \
             VALUES (?, 'owner@example.com', 'Owner', 'hash', 1, 3, ?)",
        )
        .bind(account_id.to_string())
        .bind(now)
        .execute(&pool)
        .await
        .expect("an existing Account");
        sqlx::query(
            "INSERT INTO sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen) \
             VALUES (?, ?, ?, 'browser', '', ?, ?)",
        )
        .bind(session_id.to_string())
        .bind(token_hash.as_slice())
        .bind(account_id.to_string())
        .bind(now)
        .bind(now)
        .execute(&pool)
        .await
        .expect("an existing Session");
        sqlx::query(
            "INSERT INTO spaces \
             (id, address, name, owner_account_id, status, created_at) \
             VALUES (?, 'legacy', 'Legacy', ?, 'active', ?)",
        )
        .bind(space_id.to_string())
        .bind(account_id.to_string())
        .bind(now)
        .execute(&pool)
        .await
        .expect("an existing Space");
        sqlx::query("PRAGMA user_version = 5")
            .execute(&pool)
            .await
            .expect("the v5 version");
        pool.close().await;

        let store = HostStore::open(directory.path())
            .await
            .expect("the migrated store");
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&store.pool)
            .await
            .expect("the schema version");
        assert_eq!(version, super::SCHEMA_VERSION);
        let (account, session) = store
            .authenticate(&token_hash)
            .await
            .expect("the migrated Session")
            .expect("the live Session");
        assert_eq!(account.id, account_id);
        assert_eq!(session.id, session_id);
        assert_eq!(
            store
                .space_membership(space_id, account_id)
                .await
                .expect("the legacy Owner Membership")
                .as_deref(),
            Some("owner")
        );
        let owner_rows: i64 = sqlx::query_scalar(
            "SELECT COUNT(*) FROM space_members \
             WHERE space_id = ? AND account_id = ? AND role = 'owner' AND left_at IS NULL",
        )
        .bind(space_id.to_string())
        .bind(account_id.to_string())
        .fetch_one(&store.pool)
        .await
        .expect("the backfilled Owner Membership");
        assert_eq!(owner_rows, 1);
        store
            .create_handoff(
                &[21_u8; 32],
                space_id,
                account_id,
                session_id,
                now + 60_000_000,
            )
            .await
            .expect("the legacy Owner can make a handoff");
        assert!(
            !store
                .issue_space_session(space_id, account_id, session_id)
                .await
                .expect("the legacy Owner can receive a Space session")
                .is_empty()
        );
        assert_eq!(
            store
                .spaces_for_account(account_id)
                .await
                .expect("the Owner's Spaces")
                .len(),
            1
        );

        let member = store
            .create_account("member@example.com", "Member", "hash", false, 1)
            .await
            .expect("a new Account");
        let (token, _) = store
            .create_space_invitation(account_id, space_id, Duration::from_secs(60))
            .await
            .expect("a Space invitation");
        let (_, newly_joined) = store
            .accept_space_invitation(&token, member.id)
            .await
            .expect("the invited Member");
        assert!(newly_joined);
        assert_eq!(
            store
                .space_membership(space_id, member.id)
                .await
                .expect("the Member Membership")
                .as_deref(),
            Some("member")
        );
        assert_eq!(
            store
                .spaces_for_account(account_id)
                .await
                .expect("the legacy Owner's Spaces")
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn a_v6_database_gains_cold_retention_without_losing_spaces_or_sessions() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let host = directory.path().join("host");
        std::fs::create_dir_all(&host).expect("a host directory");
        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(host.join("host.db"))
            .create_if_missing(true);
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("a v6 database");
        sqlx::query(
            "CREATE TABLE accounts (\
                 id TEXT PRIMARY KEY, email TEXT NOT NULL UNIQUE, \
                 display_name TEXT NOT NULL, password_hash TEXT NOT NULL, \
                 is_operator INTEGER NOT NULL, space_quota INTEGER NOT NULL, \
                 status TEXT NOT NULL DEFAULT 'active', \
                 email_verified INTEGER NOT NULL DEFAULT 0, created_at INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .expect("the v6 Accounts table");
        sqlx::query(
            "CREATE TABLE sessions (\
                 id TEXT PRIMARY KEY, token_hash BLOB NOT NULL UNIQUE, \
                 account_id TEXT NOT NULL, kind TEXT NOT NULL, name TEXT NOT NULL, \
                 created_at INTEGER NOT NULL, last_seen INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .expect("the v6 Sessions table");
        sqlx::query(
            "CREATE TABLE spaces (\
                 id TEXT PRIMARY KEY, address TEXT NOT NULL UNIQUE, \
                 name TEXT NOT NULL, owner_account_id TEXT NOT NULL, \
                 status TEXT NOT NULL, created_at INTEGER NOT NULL)",
        )
        .execute(&pool)
        .await
        .expect("the v6 Spaces table");
        let account_id = neha::id::Id::new();
        let session_id = neha::id::Id::new();
        let space_id = neha::id::Id::new();
        let token_hash = [17_u8; 32];
        let now = neha::time::Timestamp::now().as_microseconds();
        sqlx::query(
            "INSERT INTO accounts \
             (id, email, display_name, password_hash, is_operator, space_quota, created_at) \
             VALUES (?, 'owner@example.com', 'Owner', 'hash', 1, 3, ?)",
        )
        .bind(account_id.to_string())
        .bind(now)
        .execute(&pool)
        .await
        .expect("an existing Account");
        sqlx::query(
            "INSERT INTO sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen) \
             VALUES (?, ?, ?, 'browser', '', ?, ?)",
        )
        .bind(session_id.to_string())
        .bind(token_hash.as_slice())
        .bind(account_id.to_string())
        .bind(now)
        .bind(now)
        .execute(&pool)
        .await
        .expect("an existing Session");
        sqlx::query(
            "INSERT INTO spaces (id, address, name, owner_account_id, status, created_at) \
             VALUES (?, 'legacy', 'Legacy', ?, 'active', ?)",
        )
        .bind(space_id.to_string())
        .bind(account_id.to_string())
        .bind(now)
        .execute(&pool)
        .await
        .expect("an existing Space");
        sqlx::query("PRAGMA user_version = 6")
            .execute(&pool)
            .await
            .expect("the v6 version");
        pool.close().await;

        let store = HostStore::open(directory.path())
            .await
            .expect("the migrated store");
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&store.pool)
            .await
            .expect("the schema version");
        assert_eq!(version, super::SCHEMA_VERSION);
        let (account, session) = store
            .authenticate(&token_hash)
            .await
            .expect("the migrated Session")
            .expect("the live Session");
        assert_eq!(account.id, account_id);
        assert_eq!(session.id, session_id);
        let space = store
            .space(space_id)
            .await
            .expect("the Space")
            .expect("the Space");
        assert_eq!(space.address, "legacy");
        assert_eq!(space.status, "active");
        assert_eq!(space.deleted_at, None);
        assert!(
            !store
                .sealed_address("legacy")
                .await
                .expect("the address reservation")
        );
        assert_eq!(
            store
                .spaces_for_owner(account_id)
                .await
                .expect("the Owner's Spaces")
                .len(),
            1
        );
    }

    #[tokio::test]
    async fn one_space_invitation_admits_exactly_one_account() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let owner = store
            .create_account("owner@example.com", "Owner", "hash", false, 1)
            .await
            .expect("the Owner");
        let first = store
            .create_account("first@example.com", "First", "hash", false, 1)
            .await
            .expect("the first Account");
        let second = store
            .create_account("second@example.com", "Second", "hash", false, 1)
            .await
            .expect("the second Account");
        let space_id = neha::id::Id::new();
        store
            .reserve_space(space_id, "shared", "Shared", owner.id, 1, None)
            .await
            .expect("the Space");
        store
            .activate_space(space_id)
            .await
            .expect("the active Space");
        let (token, _) = store
            .create_space_invitation(owner.id, space_id, Duration::from_secs(60))
            .await
            .expect("the invitation");
        let first_id = first.id;
        let second_id = second.id;

        let (first, second) = tokio::join!(
            store.accept_space_invitation(&token, first_id),
            store.accept_space_invitation(&token, second_id),
        );
        let winner = match (first, second) {
            (Ok((invitation, true)), Err(HostError::Invitation(_))) => {
                invitation.used_by.expect("the winning Account")
            }
            (Err(HostError::Invitation(_)), Ok((invitation, true))) => {
                invitation.used_by.expect("the winning Account")
            }
            other => panic!("one Space invitation must win: {other:?}"),
        };
        let loser = if winner == first_id {
            second_id
        } else {
            first_id
        };
        assert_eq!(
            store
                .space_membership(space_id, winner)
                .await
                .expect("the winning Membership")
                .as_deref(),
            Some("member")
        );
        assert!(
            store
                .space_membership(space_id, loser)
                .await
                .expect("the losing Membership")
                .is_none()
        );
        assert_eq!(
            store
                .space_membership(space_id, owner.id)
                .await
                .expect("the Owner Membership")
                .as_deref(),
            Some("owner")
        );
        assert!(
            store
                .space_invitation_info(&token)
                .await
                .expect("the invitation")
                .expect("the consumed invitation")
                .3
        );
    }

    #[tokio::test]
    async fn a_v8_database_keeps_invitations_and_revocation_closes_the_member_slot() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let owner = store
            .create_account("owner@example.com", "Owner", "hash", false, 1)
            .await
            .expect("the Owner");
        let member = store
            .create_account("member@example.com", "Member", "hash", false, 1)
            .await
            .expect("the Member");
        let space_id = neha::id::Id::new();
        store
            .reserve_space(space_id, "shared", "Shared", owner.id, 1, None)
            .await
            .expect("the Space");
        store
            .activate_space(space_id)
            .await
            .expect("the active Space");
        let (token, invitation) = store
            .create_space_invitation(owner.id, space_id, Duration::from_secs(60))
            .await
            .expect("the invitation");
        store.pool.close().await;

        let options = sqlx::sqlite::SqliteConnectOptions::new()
            .filename(directory.path().join("host/host.db"));
        let pool = sqlx::sqlite::SqlitePoolOptions::new()
            .max_connections(1)
            .connect_with(options)
            .await
            .expect("the v8 database");
        sqlx::query("ALTER TABLE space_invitations DROP COLUMN revoked_at")
            .execute(&pool)
            .await
            .expect("the v8 invitation table");
        sqlx::query("PRAGMA user_version = 8")
            .execute(&pool)
            .await
            .expect("the v8 version");
        pool.close().await;

        let store = HostStore::open(directory.path())
            .await
            .expect("the migrated store");
        let version: i64 = sqlx::query_scalar("PRAGMA user_version")
            .fetch_one(&store.pool)
            .await
            .expect("the schema version");
        assert_eq!(version, super::SCHEMA_VERSION);
        let preserved = store
            .space_invitation(&token)
            .await
            .expect("the preserved invitation")
            .expect("the invitation row");
        assert_eq!(preserved.id, invitation.id);
        assert_eq!(preserved.revoked_at, None);
        assert!(
            store
                .revoke_space_invitation(space_id, invitation.id)
                .await
                .unwrap()
        );
        assert!(store.live_space_invitation(&token).await.unwrap().is_none());
        assert!(store.space_invitation_info(&token).await.unwrap().is_none());
        assert!(matches!(
            store.accept_space_invitation(&token, member.id).await,
            Err(HostError::Invitation(_))
        ));
        assert!(
            store
                .space_membership(space_id, member.id)
                .await
                .expect("the Membership")
                .is_none(),
            "a revoked invitation must not consume a Member slot"
        );
    }

    #[tokio::test]
    async fn a_failed_space_registration_rolls_back_every_write_and_keeps_its_code() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let owner = store
            .create_account("owner@example.com", "Owner", "hash", false, 1)
            .await
            .expect("the Owner");
        let space_id = neha::id::Id::new();
        store
            .reserve_space(space_id, "shared", "Shared", owner.id, 1, None)
            .await
            .expect("the Space");
        store
            .activate_space(space_id)
            .await
            .expect("the active Space");
        let (token, invitation) = store
            .create_space_invitation(owner.id, space_id, Duration::from_secs(60))
            .await
            .expect("the invitation");
        let purpose = super::space_invitation_code_purpose(invitation.id);
        let code = store
            .create_email_code(&purpose, "member@example.com", Duration::from_secs(60))
            .await
            .expect("the email code");
        store
            .create_session(owner.id, "browser", "", &[42_u8; 32])
            .await
            .expect("a Session whose hash the registration will collide with");

        let failed = store
            .register_space_account(
                &token,
                "member@example.com",
                "Member",
                "password-hash",
                &[42_u8; 32],
                Some(&code),
                true,
            )
            .await;
        assert!(failed.is_err(), "the duplicate Session hash must fail");
        assert!(
            store
                .account_by_email("member@example.com")
                .await
                .expect("the Account lookup")
                .is_none()
        );
        assert_eq!(
            store
                .space_member_accounts(space_id)
                .await
                .expect("the Membership lookup"),
            [owner.id]
        );
        assert!(
            !store
                .space_invitation_info(&token)
                .await
                .expect("the invitation")
                .expect("the invitation row")
                .3
        );
        let used_at: Option<i64> =
            sqlx::query_scalar("SELECT used_at FROM email_codes WHERE purpose = ? AND email = ?")
                .bind(&purpose)
                .bind("member@example.com")
                .fetch_one(&store.pool)
                .await
                .expect("the rolled-back code");
        assert_eq!(used_at, None);

        let (account, session, registered_space) = store
            .register_space_account(
                &token,
                "member@example.com",
                "Member",
                "password-hash",
                &[43_u8; 32],
                Some(&code),
                true,
            )
            .await
            .expect("the retry with the restored code");
        assert_eq!(registered_space, space_id);
        assert_eq!(account.space_quota, 0);
        assert!(account.email_verified);
        assert_eq!(
            store
                .space_membership(space_id, account.id)
                .await
                .expect("the Membership")
                .as_deref(),
            Some("member")
        );
        assert_eq!(
            store
                .space_invitation_used_by(&token)
                .await
                .expect("the invitation consumer"),
            Some(account.id)
        );
        let kind: String = sqlx::query_scalar("SELECT kind FROM sessions WHERE id = ?")
            .bind(session.id.to_string())
            .fetch_one(&store.pool)
            .await
            .expect("the root Session");
        assert_eq!(kind, "space-invitation");
        let used_at: Option<i64> =
            sqlx::query_scalar("SELECT used_at FROM email_codes WHERE purpose = ? AND email = ?")
                .bind(&purpose)
                .bind("member@example.com")
                .fetch_one(&store.pool)
                .await
                .expect("the consumed code");
        assert!(used_at.is_some());
    }

    #[tokio::test]
    async fn a_failed_invitation_redemption_rolls_back_its_email_code() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let existing = store
            .create_account("member@example.com", "Member", "hash", false, 1)
            .await
            .expect("an existing Account");
        let (token, _) = store
            .create_account_invitation(existing.id, 2, std::time::Duration::from_secs(60))
            .await
            .expect("an invitation");
        let code = store
            .create_email_code("invite", "member@example.com", Duration::from_secs(60))
            .await
            .expect("an email code");

        let refused = store
            .redeem_account_invitation(
                &token,
                "member@example.com",
                "Duplicate",
                "new-hash",
                &[3_u8; 32],
                Some(&code),
                true,
            )
            .await;
        assert!(matches!(refused, Err(HostError::EmailTaken)), "{refused:?}");
        let used_at: Option<i64> = sqlx::query_scalar(
            "SELECT used_at FROM email_codes WHERE purpose = 'invite' AND email = ?",
        )
        .bind("member@example.com")
        .fetch_one(&store.pool)
        .await
        .expect("the email code state");
        assert_eq!(used_at, None);
        assert!(
            store
                .consume_email_code("invite", "member@example.com", &code)
                .await
                .expect("the rolled-back code")
        );
    }

    #[tokio::test]
    async fn an_invitation_race_rolls_back_the_losing_email_code() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let owner = store
            .create_account("owner@example.com", "Owner", "hash", false, 1)
            .await
            .expect("the inviter");
        let (token, _) = store
            .create_account_invitation(owner.id, 2, std::time::Duration::from_secs(60))
            .await
            .expect("an invitation");
        let first_code = store
            .create_email_code("invite", "first@example.com", Duration::from_secs(60))
            .await
            .expect("the first code");
        let second_code = store
            .create_email_code("invite", "second@example.com", Duration::from_secs(60))
            .await
            .expect("the second code");

        let (first, second) = tokio::join!(
            store.redeem_account_invitation(
                &token,
                "first@example.com",
                "First",
                "first-hash",
                &[1_u8; 32],
                Some(&first_code),
                true,
            ),
            store.redeem_account_invitation(
                &token,
                "second@example.com",
                "Second",
                "second-hash",
                &[2_u8; 32],
                Some(&second_code),
                true,
            ),
        );
        let winner = match (first, second) {
            (Ok(account), Err(HostError::Invitation(_))) => account,
            (Err(HostError::Invitation(_)), Ok(account)) => account,
            other => panic!("one invitation redemption must win: {other:?}"),
        };
        assert!(winner.email_verified);
        let first_used: Option<i64> = sqlx::query_scalar(
            "SELECT used_at FROM email_codes WHERE purpose = 'invite' AND email = ?",
        )
        .bind("first@example.com")
        .fetch_one(&store.pool)
        .await
        .expect("the first code state");
        let second_used: Option<i64> = sqlx::query_scalar(
            "SELECT used_at FROM email_codes WHERE purpose = 'invite' AND email = ?",
        )
        .bind("second@example.com")
        .fetch_one(&store.pool)
        .await
        .expect("the second code state");
        assert_eq!(first_used.is_some(), winner.email == "first@example.com");
        assert_eq!(second_used.is_some(), winner.email == "second@example.com");
        assert_eq!(store.all_accounts().await.expect("Accounts").len(), 2);
    }

    #[tokio::test]
    async fn password_reset_requires_verification_and_commits_attempts_and_revocation() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let account = store
            .create_account("member@example.com", "Member", "old-hash", false, 1)
            .await
            .expect("an Account");
        let session = store
            .create_session(account.id, "browser", "", &[4_u8; 32])
            .await
            .expect("a root Session");
        let space = neha::id::Id::new();
        store
            .insert_space(space, "reset-space", "Reset", account.id)
            .await
            .expect("a Space");
        store.activate_space(space).await.expect("the active Space");
        let _space_token = store
            .issue_space_session(space, account.id, session.id)
            .await
            .expect("a Space Session");
        let code = store
            .create_email_code("reset", "member@example.com", Duration::from_secs(60))
            .await
            .expect("a reset code");

        let unverified = store
            .reset_password(account.id, "member@example.com", &code, "new-hash")
            .await
            .expect("an unverified reset");
        assert_eq!(unverified, None);
        let used_at: Option<i64> = sqlx::query_scalar(
            "SELECT used_at FROM email_codes WHERE purpose = 'reset' AND email = ?",
        )
        .bind("member@example.com")
        .fetch_one(&store.pool)
        .await
        .expect("the reset code state");
        assert_eq!(used_at, None);

        let verification = store
            .create_email_code("account", "member@example.com", Duration::from_secs(60))
            .await
            .expect("a verification code");
        let verified = store
            .verify_account_email(account.id, "member@example.com", &verification)
            .await
            .expect("email verification")
            .expect("the verified Account");
        assert!(verified.email_verified);

        let wrong = store
            .reset_password(account.id, "member@example.com", "wrong", "new-hash")
            .await
            .expect("a wrong reset code");
        assert_eq!(wrong, None);
        let attempts: i64 = sqlx::query_scalar(
            "SELECT attempts FROM email_codes WHERE purpose = 'reset' AND email = ?",
        )
        .bind("member@example.com")
        .fetch_one(&store.pool)
        .await
        .expect("the reset attempts");
        assert_eq!(attempts, 1);
        let (unchanged, hash) = store
            .account_by_email("member@example.com")
            .await
            .expect("the Account")
            .expect("the Account");
        assert_eq!(hash, "old-hash");
        assert!(unchanged.email_verified);
        assert_eq!(
            store.session_ids(account.id).await.expect("sessions"),
            [session.id]
        );

        let revoked = store
            .reset_password(account.id, "member@example.com", &code, "new-hash")
            .await
            .expect("a valid reset")
            .expect("the revoked Sessions");
        assert_eq!(revoked, [session.id]);
        let (_, hash) = store
            .account_by_email("member@example.com")
            .await
            .expect("the Account")
            .expect("the Account");
        assert_eq!(hash, "new-hash");
        assert!(
            store
                .session_ids(account.id)
                .await
                .expect("sessions")
                .is_empty()
        );
        let space_sessions: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM space_sessions WHERE account_id = ?")
                .bind(account.id.to_string())
                .fetch_one(&store.pool)
                .await
                .expect("the Space Sessions");
        assert_eq!(space_sessions, 0);
    }

    #[tokio::test]
    async fn checked_session_creation_rejects_a_changed_password_hash() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let account = store
            .create_account("member@example.com", "Member", "old-hash", false, 1)
            .await
            .expect("an Account");
        assert!(
            store
                .set_password_hash(account.id, "new-hash")
                .await
                .expect("the password")
        );
        let refused = store
            .create_session_checked(account.id, "old-hash", "browser", "", &[5_u8; 32])
            .await;
        assert!(
            matches!(refused, Err(HostError::AccountDisabled)),
            "{refused:?}"
        );
        let session = store
            .create_session_checked(account.id, "new-hash", "browser", "", &[6_u8; 32])
            .await
            .expect("the current password hash");
        assert_eq!(session.account_id, account.id);
    }

    #[tokio::test]
    async fn a_new_email_code_replaces_the_unused_one_and_cannot_be_reused() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let first = store
            .create_email_code(
                "invite",
                "Member@Example.com",
                std::time::Duration::from_secs(60),
            )
            .await
            .expect("the first code");
        let second = store
            .create_email_code(
                "invite",
                "member@example.com",
                std::time::Duration::from_secs(60),
            )
            .await
            .expect("the replacement code");
        assert!(
            !store
                .consume_email_code("invite", "member@example.com", &first)
                .await
                .expect("the replaced code")
        );
        assert!(
            store
                .consume_email_code("invite", "member@example.com", &second)
                .await
                .expect("the live code")
        );
        assert!(
            !store
                .consume_email_code("invite", "member@example.com", &second)
                .await
                .expect("the used code")
        );
    }

    #[tokio::test]
    async fn five_wrong_attempts_lock_an_email_code() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let code = store
            .create_email_code("reset", "member@example.com", Duration::from_secs(60))
            .await
            .expect("an email code");
        let wrong = if code == "000000" { "000001" } else { "000000" };
        for _ in 0..5 {
            assert!(
                !store
                    .consume_email_code("reset", "member@example.com", wrong)
                    .await
                    .expect("a wrong code")
            );
        }
        assert!(
            !store
                .consume_email_code("reset", "member@example.com", &code)
                .await
                .expect("the locked code")
        );
    }

    #[tokio::test]
    async fn an_expired_email_code_cannot_be_used() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let code = store
            .create_email_code("reset", "member@example.com", Duration::ZERO)
            .await
            .expect("an expired email code");
        assert!(
            !store
                .consume_email_code("reset", "member@example.com", &code)
                .await
                .expect("the expired code")
        );
    }

    #[tokio::test]
    async fn a_reservation_holds_the_last_slot() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let account = store
            .create_account("owner@example.com", "Owner", "hash", false, 1)
            .await
            .expect("an account");
        store
            .reserve_space(neha::id::Id::new(), "one", "One", account.id, 1, None)
            .await
            .expect("the first Space");
        let second = store
            .reserve_space(neha::id::Id::new(), "two", "Two", account.id, 1, None)
            .await;
        assert!(matches!(second, Err(HostError::Quota)), "{second:?}");
    }

    #[tokio::test]
    async fn deleting_a_space_rechecks_its_name_in_the_write_transaction() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let owner = store
            .create_account("owner@example.com", "Owner", "hash", false, 1)
            .await
            .expect("an account");
        let space_id = neha::id::Id::new();
        store
            .reserve_space(space_id, "rename-race", "Before", owner.id, 1, None)
            .await
            .expect("the Space");
        let refused = store
            .delete_space(
                space_id,
                owner.id,
                "Before",
                neha::time::Timestamp::now().as_microseconds(),
            )
            .await;
        assert!(
            matches!(refused, Err(HostError::SpaceNotFound)),
            "{refused:?}"
        );
        store
            .activate_space(space_id)
            .await
            .expect("the active Space");
        let empty = store
            .delete_space(
                space_id,
                owner.id,
                "",
                neha::time::Timestamp::now().as_microseconds(),
            )
            .await;
        assert!(
            matches!(empty, Err(HostError::ConfirmationMismatch)),
            "{empty:?}"
        );
        store
            .rename_space(space_id, owner.id, "After")
            .await
            .expect("the concurrent rename");

        let refused = store
            .delete_space(
                space_id,
                owner.id,
                "Before",
                neha::time::Timestamp::now().as_microseconds(),
            )
            .await;
        assert!(
            matches!(refused, Err(HostError::ConfirmationMismatch)),
            "{refused:?}"
        );
        let space = store
            .space(space_id)
            .await
            .expect("the Space")
            .expect("the retained Space");
        assert_eq!(space.name, "After");
        assert_eq!(space.status, "active");
        assert_eq!(space.deleted_at, None);
        assert!(
            !store
                .sealed_address("rename-race")
                .await
                .expect("the address")
        );

        let deleted = store
            .delete_space(
                space_id,
                owner.id,
                "After",
                neha::time::Timestamp::now().as_microseconds(),
            )
            .await
            .expect("the current name confirms the deletion");
        assert_eq!(deleted.status, "deleted");
        assert!(deleted.deleted_at.is_some());
        let repeated = store
            .delete_space(
                space_id,
                owner.id,
                "After",
                neha::time::Timestamp::now().as_microseconds(),
            )
            .await;
        assert!(
            matches!(repeated, Err(HostError::SpaceNotFound)),
            "{repeated:?}"
        );
    }

    #[tokio::test]
    async fn restoring_a_space_requires_the_retention_window_and_keeps_its_address_sealed() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let owner = store
            .create_account("owner@example.com", "Owner", "hash", false, 2)
            .await
            .expect("an account");
        let fresh_id = neha::id::Id::new();
        let expired_id = neha::id::Id::new();
        for (id, address) in [(fresh_id, "fresh"), (expired_id, "expired")] {
            store
                .reserve_space(id, address, address, owner.id, 2, None)
                .await
                .expect("the Space");
            store.activate_space(id).await.expect("the active Space");
            store
                .delete_space(
                    id,
                    owner.id,
                    address,
                    neha::time::Timestamp::now().as_microseconds(),
                )
                .await
                .expect("the deleted Space");
        }
        let now = neha::time::Timestamp::now().as_microseconds();
        let retention =
            i64::try_from(super::DELETED_SPACE_RETENTION.as_micros()).unwrap_or(i64::MAX);
        sqlx::query("UPDATE spaces SET deleted_at = ? WHERE id = ?")
            .bind(now.saturating_sub(retention).saturating_sub(1))
            .bind(expired_id.to_string())
            .execute(&store.pool)
            .await
            .expect("the aged deletion");

        assert!(matches!(
            store.restore_deleted_space(expired_id).await,
            Err(HostError::SpaceNotFound)
        ));
        let restored = store
            .restore_deleted_space(fresh_id)
            .await
            .expect("the retained Space");
        assert_eq!(restored.status, "active");
        assert_eq!(restored.deleted_at, None);
        assert!(
            store
                .sealed_address("fresh")
                .await
                .expect("the sealed address")
        );
        assert!(matches!(
            store.restore_deleted_space(fresh_id).await,
            Err(HostError::SpaceNotFound)
        ));
        let deleted = store.deleted_spaces().await.expect("the deleted Spaces");
        assert_eq!(deleted.len(), 1);
        assert_eq!(deleted[0].id, expired_id);
    }

    #[tokio::test]
    async fn releasing_an_address_does_not_free_one_owned_by_a_space_row() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let owner = store
            .create_account("owner@example.com", "Owner", "hash", false, 1)
            .await
            .expect("an account");
        let id = neha::id::Id::new();
        store
            .reserve_space(id, "work", "Work", owner.id, 1, None)
            .await
            .expect("the Space");
        store.activate_space(id).await.expect("the active Space");
        store
            .delete_space(
                id,
                owner.id,
                "Work",
                neha::time::Timestamp::now().as_microseconds(),
            )
            .await
            .expect("the deleted Space");

        assert!(
            store
                .release_sealed_address("work")
                .await
                .expect("the release")
        );
        assert!(!store.address_free("work").await.expect("the owned address"));
        assert!(
            !store
                .release_sealed_address("work")
                .await
                .expect("the repeated release")
        );
        store
            .restore_deleted_space(id)
            .await
            .expect("the restored Space");
        assert!(
            !store
                .address_free("work")
                .await
                .expect("the restored address")
        );
    }

    #[tokio::test]
    async fn a_deployment_capacity_refuses_one_more_space() {
        let directory = tempfile::tempdir().expect("a temporary directory");
        let store = HostStore::open(directory.path())
            .await
            .expect("a host store");
        let first = store
            .create_account("first@example.com", "First", "hash", false, 10)
            .await
            .expect("a first account");
        let second = store
            .create_account("second@example.com", "Second", "hash", false, 10)
            .await
            .expect("a second account");
        store
            .reserve_space(neha::id::Id::new(), "one", "One", first.id, 10, Some(1))
            .await
            .expect("the first Space");
        let refused = store
            .reserve_space(neha::id::Id::new(), "two", "Two", second.id, 10, Some(1))
            .await;
        assert!(matches!(refused, Err(HostError::Capacity)), "{refused:?}");
    }
}
