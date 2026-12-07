//! SQLite storage for Control Plane passkeys, Authenticators, and device logins.

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::time::Timestamp;
use sqlx::Row;
use subtle::ConstantTimeEq as _;

use super::{HostError, SqliteHostStore, liveness_cutoffs};
use crate::hosting::store::{
    DeviceApproval, DeviceLoginPreview, DeviceLoginStart, DeviceLoginState, HostAuthenticator,
    HostPasskey, HostPasskeyUpdate, HostSession, SessionRevocation, device_code_hash,
    random_device_code, random_device_id,
};
use crate::identity::{
    MAX_PASSKEYS, MAX_PENDING_PAIRINGS, PAIRING_TTL_SECS, SESSION_AGE_TTL_SECS,
    SESSION_IDLE_TTL_SECS,
};

/// The fixed lifetime of a CLI device code.
const DEVICE_TTL: Duration = Duration::from_secs(PAIRING_TTL_SECS as u64);

impl SqliteHostStore {
    /// Adds one passkey for a live Session, enforcing the Account's limit.
    pub async fn add_passkey(
        &self,
        account: Id,
        session: Id,
        credential_id: &[u8],
        passkey_json: &str,
        name: Option<&str>,
    ) -> Result<HostPasskey, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let now = Timestamp::now().as_microseconds();
        let (idle, aged) = liveness_cutoffs(now);
        let inserted = sqlx::query(
            "INSERT INTO passkeys \
             (credential_id, account_id, passkey_json, name, created_at) \
             SELECT ?, ?, ?, ?, ? \
             WHERE EXISTS (SELECT 1 FROM sessions \
                           WHERE id = ? AND account_id = ? AND last_seen > ? AND created_at > ?) \
               AND (SELECT COUNT(*) FROM passkeys WHERE account_id = ?) < ?",
        )
        .bind(credential_id)
        .bind(account.to_string())
        .bind(passkey_json)
        .bind(name)
        .bind(now)
        .bind(session.to_string())
        .bind(account.to_string())
        .bind(idle)
        .bind(aged)
        .bind(account.to_string())
        .bind(i64::try_from(MAX_PASSKEYS).unwrap_or(i64::MAX))
        .execute(&mut *transaction)
        .await;
        match inserted {
            Ok(result) if result.rows_affected() == 1 => {}
            Ok(_) => {
                let (live, count): (i64, i64) = sqlx::query_as(
                    "SELECT \
                       (SELECT COUNT(*) FROM sessions \
                        WHERE id = ? AND account_id = ? AND last_seen > ? AND created_at > ?), \
                       (SELECT COUNT(*) FROM passkeys WHERE account_id = ?)",
                )
                .bind(session.to_string())
                .bind(account.to_string())
                .bind(idle)
                .bind(aged)
                .bind(account.to_string())
                .fetch_one(&mut *transaction)
                .await?;
                return Err(if live == 0 {
                    HostError::SessionEnded
                } else if count >= i64::try_from(MAX_PASSKEYS).unwrap_or(i64::MAX) {
                    HostError::PasskeyLimit
                } else {
                    HostError::PasskeyMissing
                });
            }
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(HostError::PasskeyTaken);
            }
            Err(error) => return Err(error.into()),
        }
        transaction.commit().await?;
        Ok(HostPasskey {
            credential_id: credential_id.to_vec(),
            account_id: account,
            passkey_json: passkey_json.to_owned(),
            name: name.map(str::to_owned),
            created_at: now,
        })
    }

    /// Returns one Account's passkeys, newest first.
    pub async fn passkeys(&self, account: Id) -> Result<Vec<HostPasskey>, HostError> {
        let rows = sqlx::query(
            "SELECT credential_id, account_id, passkey_json, name, created_at \
             FROM passkeys WHERE account_id = ? ORDER BY created_at DESC, credential_id ASC",
        )
        .bind(account.to_string())
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let account_id: String = row.try_get("account_id")?;
                Ok(HostPasskey {
                    credential_id: row.try_get("credential_id")?,
                    account_id: account_id.parse().map_err(|_| sqlx::Error::RowNotFound)?,
                    passkey_json: row.try_get("passkey_json")?,
                    name: row.try_get("name")?,
                    created_at: row.try_get("created_at")?,
                })
            })
            .collect()
    }

    /// Returns passkey metadata with live Session counts.
    pub async fn passkey_views(
        &self,
        account: Id,
        current_session: Id,
    ) -> Result<Vec<crate::passkey::PasskeyView>, HostError> {
        let now = Timestamp::now().as_microseconds();
        let (idle, aged) = liveness_cutoffs(now);
        let rows = sqlx::query(
            "SELECT p.credential_id, p.name, p.created_at, \
                    EXISTS (SELECT 1 FROM sessions s WHERE s.id = ? \
                            AND s.account_id = p.account_id AND s.passkey_id = p.credential_id \
                            AND s.last_seen > ? AND s.created_at > ?) AS current_session, \
                    (SELECT COUNT(*) FROM sessions s WHERE s.account_id = p.account_id \
                     AND s.passkey_id = p.credential_id \
                     AND s.last_seen > ? AND s.created_at > ?) AS session_count \
             FROM passkeys p WHERE p.account_id = ? \
             ORDER BY p.created_at DESC, p.credential_id ASC",
        )
        .bind(current_session.to_string())
        .bind(idle)
        .bind(aged)
        .bind(idle)
        .bind(aged)
        .bind(account.to_string())
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|row| {
                let credential_id: Vec<u8> = row.try_get("credential_id")?;
                let count: i64 = row.try_get("session_count")?;
                Ok(crate::passkey::PasskeyView {
                    id: URL_SAFE_NO_PAD.encode(credential_id),
                    created_at: row.try_get("created_at")?,
                    name: row.try_get("name")?,
                    current_session: row.try_get::<i64, _>("current_session")? != 0,
                    session_count: u32::try_from(count).unwrap_or_default(),
                })
            })
            .collect()
    }

    /// Renames one of an Account's passkeys for a live Session.
    pub async fn rename_passkey(
        &self,
        account: Id,
        session: Id,
        credential_id: &[u8],
        name: Option<&str>,
    ) -> Result<bool, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let now = Timestamp::now().as_microseconds();
        let (idle, aged) = liveness_cutoffs(now);
        let live: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM sessions WHERE id = ? AND account_id = ? \
             AND last_seen > ? AND created_at > ?",
        )
        .bind(session.to_string())
        .bind(account.to_string())
        .bind(idle)
        .bind(aged)
        .fetch_optional(&mut *transaction)
        .await?;
        if live.is_none() {
            return Err(HostError::SessionEnded);
        }
        let renamed =
            sqlx::query("UPDATE passkeys SET name = ? WHERE credential_id = ? AND account_id = ?")
                .bind(name)
                .bind(credential_id)
                .bind(account.to_string())
                .execute(&mut *transaction)
                .await?
                .rows_affected();
        transaction.commit().await?;
        Ok(renamed == 1)
    }

    /// Removes a passkey and every Session it signed in, with their Spaces.
    pub async fn remove_passkey(
        &self,
        account: Id,
        credential_id: &[u8],
    ) -> Result<Option<SessionRevocation>, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let removed =
            sqlx::query("DELETE FROM passkeys WHERE credential_id = ? AND account_id = ?")
                .bind(credential_id)
                .bind(account.to_string())
                .execute(&mut *transaction)
                .await?
                .rows_affected();
        if removed != 1 {
            transaction.commit().await?;
            return Ok(None);
        }
        let removed_sessions: Vec<String> = sqlx::query_scalar(
            "DELETE FROM sessions WHERE account_id = ? AND passkey_id = ? RETURNING id",
        )
        .bind(account.to_string())
        .bind(credential_id)
        .fetch_all(&mut *transaction)
        .await?;
        let mut sessions: Vec<Id> = Vec::with_capacity(removed_sessions.len());
        for id in removed_sessions {
            sessions.push(id.parse().map_err(|_| sqlx::Error::RowNotFound)?);
        }
        let mut removed_credentials = Vec::new();
        for session in &sessions {
            let rows: Vec<(String, String)> = sqlx::query_as(
                "DELETE FROM space_sessions WHERE host_session_id = ? \
                 RETURNING space_id, host_session_id",
            )
            .bind(session.to_string())
            .fetch_all(&mut *transaction)
            .await?;
            removed_credentials.extend(rows);
        }
        transaction.commit().await?;
        Ok(Some(SessionRevocation {
            account_id: account,
            sessions,
            credentials: super::parse_revocation_credentials(removed_credentials)?,
        }))
    }

    /// Re-reads and updates a verified credential while inserting its Session.
    #[allow(clippy::too_many_arguments)]
    pub async fn finish_passkey_sign_in(
        &self,
        account: Id,
        credential_id: &[u8],
        kind: &str,
        name: &str,
        token_hash: &[u8; 32],
        update: HostPasskeyUpdate<'_>,
    ) -> Result<HostSession, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let stored: Option<String> = sqlx::query_scalar(
            "SELECT passkey_json FROM passkeys WHERE credential_id = ? AND account_id = ?",
        )
        .bind(credential_id)
        .bind(account.to_string())
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(stored) = stored else {
            return Err(HostError::PasskeyMissing);
        };
        if let Some(state) = update(&stored)? {
            let moved = sqlx::query(
                "UPDATE passkeys SET passkey_json = ? \
                 WHERE credential_id = ? AND account_id = ?",
            )
            .bind(state)
            .bind(credential_id)
            .bind(account.to_string())
            .execute(&mut *transaction)
            .await?
            .rows_affected();
            if moved != 1 {
                return Err(HostError::PasskeyMissing);
            }
        }
        let session = insert_passkey_session(
            &mut transaction,
            account,
            credential_id,
            kind,
            name,
            token_hash,
        )
        .await?;
        transaction.commit().await?;
        Ok(session)
    }

    /// Returns one Account's sealed Authenticator row.
    pub async fn authenticator(&self, account: Id) -> Result<Option<HostAuthenticator>, HostError> {
        let row = sqlx::query(
            "SELECT account_id, sealed_seed, confirmed, last_step, updated_at \
             FROM authenticators WHERE account_id = ?",
        )
        .bind(account.to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            let account_id: String = row.try_get("account_id")?;
            Ok(HostAuthenticator {
                account_id: account_id.parse().map_err(|_| sqlx::Error::RowNotFound)?,
                sealed_seed: row.try_get("sealed_seed")?,
                confirmed: row.try_get::<i64, _>("confirmed")? != 0,
                last_step: row.try_get("last_step")?,
                updated_at: row.try_get("updated_at")?,
            })
        })
        .transpose()
    }

    /// Stores a waiting seed only when the Account has no seed yet.
    pub async fn put_authenticator(
        &self,
        account: Id,
        sealed_seed: &[u8],
        updated_at: i64,
    ) -> Result<bool, HostError> {
        let stored = sqlx::query(
            "INSERT INTO authenticators (account_id, sealed_seed, confirmed, last_step, updated_at) \
             VALUES (?, ?, 0, NULL, ?) \
             ON CONFLICT(account_id) DO NOTHING",
        )
        .bind(account.to_string())
        .bind(sealed_seed)
        .bind(updated_at)
        .execute(&self.pool)
        .await?;
        Ok(stored.rows_affected() == 1)
    }

    /// Confirms the same waiting seed and consumes its step atomically.
    pub async fn confirm_authenticator(
        &self,
        account: Id,
        sealed_seed: &[u8],
        step: u64,
        updated_at: i64,
    ) -> Result<bool, HostError> {
        let step = i64::try_from(step).unwrap_or(i64::MAX);
        let confirmed = sqlx::query(
            "UPDATE authenticators SET confirmed = 1, last_step = ?, updated_at = ? \
             WHERE account_id = ? AND confirmed = 0 AND sealed_seed = ? \
               AND (last_step IS NULL OR last_step < ?)",
        )
        .bind(step)
        .bind(updated_at)
        .bind(account.to_string())
        .bind(sealed_seed)
        .bind(step)
        .execute(&self.pool)
        .await?;
        Ok(confirmed.rows_affected() == 1)
    }

    /// Removes the exact seed a current code authorized, or resets another
    /// Account when both the seed and step are absent.
    pub async fn remove_authenticator(
        &self,
        account: Id,
        sealed_seed: Option<&[u8]>,
        step: Option<u64>,
    ) -> Result<bool, HostError> {
        let step = step.map(|step| i64::try_from(step).unwrap_or(i64::MAX));
        let removed = sqlx::query(
            "DELETE FROM authenticators WHERE account_id = ? \
             AND (? IS NULL OR (sealed_seed = ? AND (last_step IS NULL OR last_step < ?)))",
        )
        .bind(account.to_string())
        .bind(sealed_seed)
        .bind(sealed_seed)
        .bind(step)
        .execute(&self.pool)
        .await?;
        Ok(removed.rows_affected() != 0)
    }

    /// Returns whether an Account has a confirmed Authenticator.
    pub async fn has_authenticator(&self, account: Id) -> Result<bool, HostError> {
        let confirmed: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM authenticators WHERE account_id = ? AND confirmed = 1",
        )
        .bind(account.to_string())
        .fetch_optional(&self.pool)
        .await?;
        Ok(confirmed.is_some())
    }

    /// Returns every Account with a confirmed Authenticator.
    pub async fn confirmed_authenticators(&self) -> Result<Vec<Id>, HostError> {
        let rows = sqlx::query_scalar::<_, String>(
            "SELECT account_id FROM authenticators WHERE confirmed = 1",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.into_iter()
            .map(|id| {
                id.parse()
                    .map_err(|_| HostError::Invalid("bad Account id".to_owned()))
            })
            .collect()
    }

    /// Completes a password-plus-code sign-in while checking the password,
    /// sealed seed, and unconsumed step under one write lock.
    #[allow(clippy::too_many_arguments)]
    pub async fn finish_authenticator_sign_in(
        &self,
        account: Id,
        password_hash: &str,
        sealed_seed: &[u8],
        step: u64,
        kind: &str,
        name: &str,
        token_hash: &[u8; 32],
    ) -> Result<HostSession, HostError> {
        let step = i64::try_from(step).unwrap_or(i64::MAX);
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let current: Option<(String, String)> =
            sqlx::query_as("SELECT a.password_hash, a.status FROM accounts a WHERE a.id = ?")
                .bind(account.to_string())
                .fetch_optional(&mut *transaction)
                .await?;
        let Some((current, status)) = current else {
            return Err(HostError::SignInChanged);
        };
        if status != "active" || current != password_hash {
            return Err(HostError::SignInChanged);
        }
        let seed: Option<(Vec<u8>, i64)> = sqlx::query_as(
            "SELECT sealed_seed, confirmed FROM authenticators WHERE account_id = ?",
        )
        .bind(account.to_string())
        .fetch_optional(&mut *transaction)
        .await?;
        let Some((stored, confirmed)) = seed else {
            return Err(HostError::SignInChanged);
        };
        if confirmed == 0 || stored != sealed_seed {
            return Err(HostError::SignInChanged);
        }
        let consumed = sqlx::query(
            "UPDATE authenticators SET last_step = ?, updated_at = ? \
             WHERE account_id = ? AND confirmed = 1 AND sealed_seed = ? \
               AND (last_step IS NULL OR last_step < ?)",
        )
        .bind(step)
        .bind(Timestamp::now().as_microseconds())
        .bind(account.to_string())
        .bind(sealed_seed)
        .bind(step)
        .execute(&mut *transaction)
        .await?;
        if consumed.rows_affected() != 1 {
            return Err(HostError::InvalidCode);
        }
        let id = Id::new();
        let now = Timestamp::now().as_microseconds();
        sqlx::query(
            "INSERT INTO sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen, passkey_id) \
             VALUES (?, ?, ?, ?, ?, ?, ?, NULL)",
        )
        .bind(id.to_string())
        .bind(token_hash.as_slice())
        .bind(account.to_string())
        .bind(kind)
        .bind(name)
        .bind(now)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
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

    /// Starts a device login, retaining only the CLI's digests.
    pub async fn begin_device_login(
        &self,
        now: i64,
        client: &str,
        token_hash: &[u8; 32],
        poll_hash: &[u8; 32],
    ) -> Result<DeviceLoginStart, HostError> {
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let token_taken: Option<i64> = sqlx::query_scalar(
            "SELECT 1 FROM sessions WHERE token_hash = ? \
             UNION ALL SELECT 1 FROM device_logins WHERE token_hash = ? LIMIT 1",
        )
        .bind(token_hash.as_slice())
        .bind(token_hash.as_slice())
        .fetch_optional(&mut *transaction)
        .await?;
        if token_taken.is_some() {
            return Err(HostError::TokenTaken);
        }
        sqlx::query("DELETE FROM device_logins WHERE status = 'pending' AND expires_at <= ?")
            .bind(now)
            .execute(&mut *transaction)
            .await?;
        let pending: i64 =
            sqlx::query_scalar("SELECT COUNT(*) FROM device_logins WHERE status = 'pending'")
                .fetch_one(&mut *transaction)
                .await?;
        if pending >= MAX_PENDING_PAIRINGS {
            return Err(HostError::DeviceCapacity);
        }
        let (device, code) = loop {
            let device = random_device_id();
            let code = random_device_code();
            let code_hash = device_code_hash(&code);
            let taken: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM device_logins WHERE code_hash = ?")
                    .bind(code_hash.as_slice())
                    .fetch_optional(&mut *transaction)
                    .await?;
            let device_taken: Option<i64> =
                sqlx::query_scalar("SELECT 1 FROM device_logins WHERE device_id = ?")
                    .bind(&device)
                    .fetch_optional(&mut *transaction)
                    .await?;
            if taken.is_none() && device_taken.is_none() {
                break (device, code);
            }
        };
        let expires_at =
            now.saturating_add(i64::try_from(DEVICE_TTL.as_micros()).unwrap_or(i64::MAX));
        sqlx::query(
            "INSERT INTO device_logins \
             (device_id, code_hash, poll_hash, token_hash, client_name, status, account_id, \
              expires_at, created_at) VALUES (?, ?, ?, ?, ?, 'pending', NULL, ?, ?)",
        )
        .bind(&device)
        .bind(device_code_hash(&code).as_slice())
        .bind(poll_hash.as_slice())
        .bind(token_hash.as_slice())
        .bind(client)
        .bind(expires_at)
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(DeviceLoginStart { device, code })
    }

    /// Polls one device login with its plaintext polling secret.
    pub async fn poll_device_login(
        &self,
        device: &str,
        secret: &str,
        now: i64,
    ) -> Result<Option<DeviceLoginState>, HostError> {
        let row = sqlx::query(
            "SELECT poll_hash, token_hash, account_id, status, expires_at \
             FROM device_logins WHERE device_id = ?",
        )
        .bind(device)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let expected: Vec<u8> = row.try_get("poll_hash")?;
        let supplied = crate::hosting::store::hash_token(secret);
        if !bool::from(expected.as_slice().ct_eq(supplied.as_slice())) {
            return Ok(None);
        }
        let expires_at: i64 = row.try_get("expires_at")?;
        if now >= expires_at {
            return Ok(None);
        }
        match row.try_get::<String, _>("status")?.as_str() {
            "denied" => Ok(Some(DeviceLoginState::Denied)),
            "approved" => {
                let token_hash: Vec<u8> = row.try_get("token_hash")?;
                let live = sqlx::query(
                    "SELECT a.id, a.email, a.username, a.display_name, a.is_operator, \
                           a.space_quota, a.status, a.email_verified, a.created_at \
                     FROM sessions s JOIN accounts a ON a.id = s.account_id \
                     WHERE s.token_hash = ? AND a.status = 'active' \
                       AND s.last_seen > ? AND s.created_at > ?",
                )
                .bind(token_hash.as_slice())
                .bind(now.saturating_sub(SESSION_IDLE_TTL_SECS.saturating_mul(1_000_000)))
                .bind(now.saturating_sub(SESSION_AGE_TTL_SECS.saturating_mul(1_000_000)))
                .fetch_optional(&self.pool)
                .await?;
                Ok(live
                    .map(|row| -> Result<DeviceLoginState, sqlx::Error> {
                        Ok(DeviceLoginState::Approved {
                            account: super::HostAccount::from_row(&row)?,
                        })
                    })
                    .transpose()?)
            }
            _ => Ok(Some(DeviceLoginState::Pending)),
        }
    }

    /// Previews a pending code without claiming it.
    pub async fn preview_device_login(
        &self,
        code: &str,
        now: i64,
    ) -> Result<Option<DeviceLoginPreview>, HostError> {
        let row = sqlx::query(
            "SELECT client_name, expires_at FROM device_logins \
             WHERE code_hash = ? AND status = 'pending'",
        )
        .bind(device_code_hash(code).as_slice())
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let expires_at: i64 = row.try_get("expires_at")?;
        if now >= expires_at {
            return Ok(None);
        }
        Ok(Some(DeviceLoginPreview {
            client: row.try_get("client_name")?,
            expires_in: u64::try_from((expires_at - now) / 1_000_000).unwrap_or_default(),
        }))
    }

    /// Claims a code and inserts its token as an ordinary CLI Session.
    pub async fn approve_device_login(
        &self,
        code: &str,
        account: Id,
        now: i64,
    ) -> Result<Option<DeviceApproval>, HostError> {
        let code_hash = device_code_hash(code);
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let row = sqlx::query(
            "SELECT status, account_id, token_hash, client_name, expires_at \
             FROM device_logins WHERE code_hash = ?",
        )
        .bind(code_hash.as_slice())
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let expires_at: i64 = row.try_get("expires_at")?;
        if now >= expires_at {
            return Ok(None);
        }
        let status: String = row.try_get("status")?;
        let owner: Option<String> = row.try_get("account_id")?;
        if status == "approved" {
            if owner.as_deref() != Some(account.to_string().as_str()) {
                return Ok(None);
            }
            let stored = sqlx::query(
                "SELECT id, email, username, display_name, is_operator, space_quota, status, \
                        email_verified, created_at FROM accounts WHERE id = ?",
            )
            .bind(account.to_string())
            .fetch_one(&mut *transaction)
            .await?;
            return Ok(Some(DeviceApproval {
                account: super::HostAccount::from_row(&stored)?,
                already_bound: true,
            }));
        }
        if status != "pending" {
            return Ok(None);
        }
        let claimed = sqlx::query(
            "UPDATE device_logins SET status = 'approved', account_id = ? \
             WHERE code_hash = ? AND status = 'pending' AND expires_at > ?",
        )
        .bind(account.to_string())
        .bind(code_hash.as_slice())
        .bind(now)
        .execute(&mut *transaction)
        .await?;
        if claimed.rows_affected() != 1 {
            return Ok(None);
        }
        let token_hash: Vec<u8> = row.try_get("token_hash")?;
        let client: String = row.try_get("client_name")?;
        let inserted = sqlx::query(
            "INSERT INTO sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen, passkey_id) \
             SELECT ?, ?, ?, 'cli', ?, ?, ?, NULL WHERE EXISTS \
             (SELECT 1 FROM accounts WHERE id = ? AND status = 'active')",
        )
        .bind(Id::new().to_string())
        .bind(token_hash.as_slice())
        .bind(account.to_string())
        .bind(client)
        .bind(now)
        .bind(now)
        .bind(account.to_string())
        .execute(&mut *transaction)
        .await;
        match inserted {
            Ok(result) if result.rows_affected() == 1 => {}
            Ok(_) => return Err(HostError::AccountDisabled),
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(HostError::TokenTaken);
            }
            Err(error) => return Err(error.into()),
        }
        let stored = sqlx::query(
            "SELECT id, email, username, display_name, is_operator, space_quota, status, \
                    email_verified, created_at FROM accounts WHERE id = ?",
        )
        .bind(account.to_string())
        .fetch_one(&mut *transaction)
        .await?;
        let account = super::HostAccount::from_row(&stored)?;
        transaction.commit().await?;
        Ok(Some(DeviceApproval {
            account,
            already_bound: false,
        }))
    }

    /// Returns an unexpired approval already bound to this Account and code.
    pub async fn device_approval(
        &self,
        code: &str,
        account: Id,
        now: i64,
    ) -> Result<Option<DeviceApproval>, HostError> {
        let stored = sqlx::query(
            "SELECT a.id, a.email, a.username, a.display_name, a.is_operator, a.space_quota, \
                    a.status, a.email_verified, a.created_at \
             FROM device_logins l JOIN accounts a ON a.id = l.account_id \
             WHERE l.code_hash = ? AND l.status = 'approved' AND l.account_id = ? \
               AND l.expires_at > ?",
        )
        .bind(device_code_hash(code).as_slice())
        .bind(account.to_string())
        .bind(now)
        .fetch_optional(&self.pool)
        .await?;
        stored
            .map(|row| {
                Ok(DeviceApproval {
                    account: super::HostAccount::from_row(&row)?,
                    already_bound: true,
                })
            })
            .transpose()
    }

    /// Declines a pending code.
    pub async fn deny_device_login(&self, code: &str, now: i64) -> Result<bool, HostError> {
        let denied = sqlx::query(
            "UPDATE device_logins SET status = 'denied' \
             WHERE code_hash = ? AND status = 'pending' AND expires_at > ?",
        )
        .bind(device_code_hash(code).as_slice())
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(denied.rows_affected() == 1)
    }
}

/// Inserts the ordinary Session attributed to a verified passkey.
async fn insert_passkey_session(
    transaction: &mut sqlx::SqliteConnection,
    account: Id,
    credential_id: &[u8],
    kind: &str,
    name: &str,
    token_hash: &[u8; 32],
) -> Result<HostSession, HostError> {
    let id = Id::new();
    let now = Timestamp::now().as_microseconds();
    let inserted = sqlx::query(
        "INSERT INTO sessions \
         (id, token_hash, account_id, kind, name, created_at, last_seen, passkey_id) \
         SELECT ?, ?, ?, ?, ?, ?, ?, ? WHERE EXISTS \
         (SELECT 1 FROM accounts WHERE id = ? AND status = 'active')",
    )
    .bind(id.to_string())
    .bind(token_hash.as_slice())
    .bind(account.to_string())
    .bind(kind)
    .bind(name)
    .bind(now)
    .bind(now)
    .bind(credential_id)
    .bind(account.to_string())
    .execute(&mut *transaction)
    .await?;
    if inserted.rows_affected() != 1 {
        return Err(HostError::AccountDisabled);
    }
    Ok(HostSession {
        id,
        account_id: account,
        kind: kind.to_owned(),
        name: name.to_owned(),
        passkey_id: Some(credential_id.to_vec()),
        created_at: now,
        last_seen: now,
    })
}
