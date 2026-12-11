//! PostgreSQL storage for Control Plane passkeys, Authenticators, and device logins.

use std::time::Duration;

use neha::id::Id;
use neha::time::Timestamp;
use neha_space::postgres::{pg_query, pg_query_as, pg_query_scalar};
use sqlx::Row;
use subtle::ConstantTimeEq as _;

use super::{FromPgRow as _, HostError, PostgresHostStore, liveness_cutoffs};
use crate::hosting::store::host_rows::{
    inserted_session, passkey_insert_error, passkey_limit,
    postgres_security::{authenticator_from_row, passkey_from_row, passkey_view_from_row},
};
use crate::hosting::store::{
    DeviceApproval, DeviceLoginPreview, DeviceLoginStart, DeviceLoginState, HostAuthenticator,
    HostPasskey, HostPasskeyUpdate, HostSession, SessionRevocation, device_code_hash,
    random_device_code, random_device_id,
};
use neha_space::identity::{
    MAX_PENDING_PAIRINGS, PAIRING_TTL_SECS, SESSION_AGE_TTL_SECS, SESSION_IDLE_TTL_SECS,
};

/// The fixed lifetime of a CLI device code.
const DEVICE_TTL: Duration = Duration::from_secs(PAIRING_TTL_SECS as u64);

impl PostgresHostStore {
    /// Adds one passkey for a live Session, enforcing the Account's limit.
    pub async fn add_passkey(
        &self,
        account: Id,
        session: Id,
        credential_id: &[u8],
        passkey_json: &str,
        name: Option<&str>,
    ) -> Result<HostPasskey, HostError> {
        let mut transaction = self.pool.begin().await?;
        pg_query("SELECT pg_advisory_xact_lock(734_220_010)")
            .execute(&mut *transaction)
            .await?;
        let now = Timestamp::now().as_microseconds();
        let (idle, aged) = liveness_cutoffs(now);
        let inserted = pg_query(
            "INSERT INTO host_passkeys \
             (credential_id, account_id, passkey_json, name, created_at) \
             SELECT $1, $2, $3, $4, $5 \
             WHERE EXISTS (SELECT 1 FROM host_sessions \
                           WHERE id = $6 AND account_id = $7 AND last_seen > $8 AND created_at > $9) \
               AND (SELECT COUNT(*) FROM host_passkeys WHERE account_id = $10) < $11",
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
        .bind(passkey_limit())
        .execute(&mut *transaction)
        .await;
        match inserted {
            Ok(result) if result.rows_affected() == 1 => {}
            Ok(_) => {
                let (live, count): (i64, i64) = pg_query_as(
                    "SELECT \
                       (SELECT COUNT(*) FROM host_sessions \
                        WHERE id = $1 AND account_id = $2 AND last_seen > $3 AND created_at > $4), \
                       (SELECT COUNT(*) FROM host_passkeys WHERE account_id = $5)",
                )
                .bind(session.to_string())
                .bind(account.to_string())
                .bind(idle)
                .bind(aged)
                .bind(account.to_string())
                .fetch_one(&mut *transaction)
                .await?;
                return Err(passkey_insert_error(live, count));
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
        let rows = pg_query(
            "SELECT credential_id, account_id, passkey_json, name, created_at \
             FROM host_passkeys WHERE account_id = $1 ORDER BY created_at DESC, credential_id ASC",
        )
        .bind(account.to_string())
        .fetch_all(&self.pool)
        .await?;
        let keys = rows
            .iter()
            .map(passkey_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(keys)
    }

    /// Returns passkey metadata with live Session counts.
    pub async fn passkey_views(
        &self,
        account: Id,
        current_session: Id,
    ) -> Result<Vec<crate::passkey::PasskeyView>, HostError> {
        let now = Timestamp::now().as_microseconds();
        let (idle, aged) = liveness_cutoffs(now);
        let rows = pg_query(
            "SELECT p.credential_id, p.name, p.created_at, \
                    EXISTS (SELECT 1 FROM host_sessions s WHERE s.id = $1 \
                            AND s.account_id = p.account_id AND s.passkey_id = p.credential_id \
                            AND s.last_seen > $2 AND s.created_at > $3) AS current_session, \
                    (SELECT COUNT(*) FROM host_sessions s WHERE s.account_id = p.account_id \
                     AND s.passkey_id = p.credential_id \
                     AND s.last_seen > $4 AND s.created_at > $5) AS session_count \
             FROM host_passkeys p WHERE p.account_id = $6 \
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
        let views = rows
            .iter()
            .map(passkey_view_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(views)
    }

    /// Renames one of an Account's passkeys for a live Session.
    pub async fn rename_passkey(
        &self,
        account: Id,
        session: Id,
        credential_id: &[u8],
        name: Option<&str>,
    ) -> Result<bool, HostError> {
        let mut transaction = self.pool.begin().await?;
        pg_query("SELECT pg_advisory_xact_lock(734_220_010)")
            .execute(&mut *transaction)
            .await?;
        let now = Timestamp::now().as_microseconds();
        let (idle, aged) = liveness_cutoffs(now);
        let live: Option<i64> = pg_query_scalar(
            "SELECT 1 FROM host_sessions WHERE id = $1 AND account_id = $2 \
             AND last_seen > $3 AND created_at > $4",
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
        let renamed = pg_query(
            "UPDATE host_passkeys SET name = $1 WHERE credential_id = $2 AND account_id = $3",
        )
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
        let mut transaction = self.pool.begin().await?;
        pg_query("SELECT pg_advisory_xact_lock(734_220_010)")
            .execute(&mut *transaction)
            .await?;
        let removed =
            pg_query("DELETE FROM host_passkeys WHERE credential_id = $1 AND account_id = $2")
                .bind(credential_id)
                .bind(account.to_string())
                .execute(&mut *transaction)
                .await?
                .rows_affected();
        if removed != 1 {
            transaction.commit().await?;
            return Ok(None);
        }
        let removed_sessions: Vec<String> = pg_query_scalar(
            "DELETE FROM host_sessions WHERE account_id = $1 AND passkey_id = $2 RETURNING id",
        )
        .bind(account.to_string())
        .bind(credential_id)
        .fetch_all(&mut *transaction)
        .await?;
        let mut sessions: Vec<Id> = Vec::with_capacity(removed_sessions.len());
        for id in removed_sessions {
            sessions.push(id.parse().map_err(|_| sqlx::Error::RowNotFound)?);
        }
        let removed_credentials: Vec<(String, String)> = if sessions.is_empty() {
            Vec::new()
        } else {
            pg_query_as(
                "DELETE FROM space_sessions WHERE host_session_id = ANY(?) \
                 RETURNING space_id, host_session_id",
            )
            .bind(
                sessions
                    .iter()
                    .map(|session| session.to_string())
                    .collect::<Vec<_>>(),
            )
            .fetch_all(&mut *transaction)
            .await?
        };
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
        let mut transaction = self.pool.begin().await?;
        pg_query("SELECT pg_advisory_xact_lock(734_220_010)")
            .execute(&mut *transaction)
            .await?;
        lock_account(&mut transaction, account).await?;
        let stored: Option<String> = pg_query_scalar(
            "SELECT passkey_json FROM host_passkeys WHERE credential_id = $1 AND account_id = $2",
        )
        .bind(credential_id)
        .bind(account.to_string())
        .fetch_optional(&mut *transaction)
        .await?;
        let Some(stored) = stored else {
            return Err(HostError::PasskeyMissing);
        };
        if let Some(state) = update(&stored)? {
            let moved = pg_query(
                "UPDATE host_passkeys SET passkey_json = $1 \
                 WHERE credential_id = $2 AND account_id = $3",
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
        let row = pg_query(
            "SELECT account_id, sealed_seed, confirmed, last_step, updated_at \
             FROM host_authenticators WHERE account_id = $1",
        )
        .bind(account.to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| authenticator_from_row(&row).map_err(HostError::from))
            .transpose()
    }

    /// Stores a waiting seed only when the Account has no seed yet.
    pub async fn put_authenticator(
        &self,
        account: Id,
        sealed_seed: &[u8],
        updated_at: i64,
    ) -> Result<bool, HostError> {
        let mut transaction = self.pool.begin().await?;
        lock_account(&mut transaction, account).await?;
        let stored = pg_query(
            "INSERT INTO host_authenticators (account_id, sealed_seed, confirmed, last_step, updated_at) \
             VALUES ($1, $2, 0, NULL, $3) \
             ON CONFLICT(account_id) DO NOTHING",
        )
        .bind(account.to_string())
        .bind(sealed_seed)
        .bind(updated_at)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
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
        let mut transaction = self.pool.begin().await?;
        lock_account(&mut transaction, account).await?;
        let confirmed = pg_query(
            "UPDATE host_authenticators SET confirmed = 1, last_step = $1, updated_at = $2 \
             WHERE account_id = $3 AND confirmed = 0 AND sealed_seed = $4 \
               AND (last_step IS NULL OR last_step < $5)",
        )
        .bind(step)
        .bind(updated_at)
        .bind(account.to_string())
        .bind(sealed_seed)
        .bind(step)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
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
        let mut transaction = self.pool.begin().await?;
        lock_account(&mut transaction, account).await?;
        let removed = pg_query(
            "DELETE FROM host_authenticators WHERE account_id = $1 \
             AND ($2 IS NULL OR (sealed_seed = $3 AND (last_step IS NULL OR last_step < $4)))",
        )
        .bind(account.to_string())
        .bind(sealed_seed)
        .bind(sealed_seed)
        .bind(step)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(removed.rows_affected() != 0)
    }

    /// Advances the confirmed seed's accepted step when `step` is newer.
    pub async fn consume_authenticator_step(
        &self,
        account: Id,
        sealed_seed: &[u8],
        step: u64,
    ) -> Result<bool, HostError> {
        let step = i64::try_from(step).unwrap_or(i64::MAX);
        let mut transaction = self.pool.begin().await?;
        lock_account(&mut transaction, account).await?;
        let consumed = pg_query(
            "UPDATE host_authenticators SET last_step = $1, updated_at = $2 \
             WHERE account_id = $3 AND confirmed = 1 AND sealed_seed = $4 \
               AND (last_step IS NULL OR last_step < $5)",
        )
        .bind(step)
        .bind(Timestamp::now().as_microseconds())
        .bind(account.to_string())
        .bind(sealed_seed)
        .bind(step)
        .execute(&mut *transaction)
        .await?;
        transaction.commit().await?;
        Ok(consumed.rows_affected() == 1)
    }

    /// Returns whether an Account has a confirmed Authenticator.
    pub async fn has_authenticator(&self, account: Id) -> Result<bool, HostError> {
        let confirmed: Option<i64> = pg_query_scalar(
            "SELECT 1 FROM host_authenticators WHERE account_id = $1 AND confirmed = 1",
        )
        .bind(account.to_string())
        .fetch_optional(&self.pool)
        .await?;
        Ok(confirmed.is_some())
    }

    /// Returns every Account with a confirmed Authenticator.
    pub async fn confirmed_authenticators(&self) -> Result<Vec<Id>, HostError> {
        let rows = pg_query_scalar::<String>(
            "SELECT account_id FROM host_authenticators WHERE confirmed = 1",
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
    /// sealed seed, unconsumed step, and expected address under one write lock.
    #[allow(clippy::too_many_arguments)]
    pub async fn finish_authenticator_sign_in(
        &self,
        account: Id,
        password_hash: &str,
        sealed_seed: &[u8],
        step: u64,
        expected_email: Option<&str>,
        kind: &str,
        name: &str,
        token_hash: &[u8; 32],
    ) -> Result<HostSession, HostError> {
        let step = i64::try_from(step).unwrap_or(i64::MAX);
        let mut transaction = self.pool.begin().await?;
        lock_account(&mut transaction, account).await?;
        let current: Option<(String, String, Option<String>)> = pg_query_as(
            "SELECT a.password_hash, a.status, a.email FROM host_accounts a WHERE a.id = $1",
        )
        .bind(account.to_string())
        .fetch_optional(&mut *transaction)
        .await?;
        let Some((current, status, email)) = current else {
            return Err(HostError::SignInChanged);
        };
        if status != "active"
            || current != password_hash
            || expected_email.is_some_and(|expected| email.as_deref() != Some(expected))
        {
            return Err(HostError::SignInChanged);
        }
        let seed: Option<(Vec<u8>, i64)> = pg_query_as(
            "SELECT sealed_seed, confirmed FROM host_authenticators WHERE account_id = $1",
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
        let consumed = pg_query(
            "UPDATE host_authenticators SET last_step = $1, updated_at = $2 \
             WHERE account_id = $3 AND confirmed = 1 AND sealed_seed = $4 \
               AND (last_step IS NULL OR last_step < $5)",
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
        pg_query(
            "INSERT INTO host_sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen, passkey_id) \
             VALUES ($1, $2, $3, $4, $5, $6, $7, NULL)",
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
        inserted_session(1, id, account, None, kind, name, now)
    }

    /// Starts a device login, retaining only the CLI's digests.
    pub async fn begin_device_login(
        &self,
        now: i64,
        client: &str,
        token_hash: &[u8; 32],
        poll_hash: &[u8; 32],
    ) -> Result<DeviceLoginStart, HostError> {
        let mut transaction = self.pool.begin().await?;
        pg_query("SELECT pg_advisory_xact_lock(734_220_010)")
            .execute(&mut *transaction)
            .await?;
        let token_taken: Option<i64> = pg_query_scalar(
            "SELECT 1 FROM host_sessions WHERE token_hash = $1 \
             UNION ALL SELECT 1 FROM host_device_logins WHERE token_hash = $2 LIMIT 1",
        )
        .bind(token_hash.as_slice())
        .bind(token_hash.as_slice())
        .fetch_optional(&mut *transaction)
        .await?;
        if token_taken.is_some() {
            return Err(HostError::TokenTaken);
        }
        pg_query("DELETE FROM host_device_logins WHERE status = 'pending' AND expires_at <= $1")
            .bind(now)
            .execute(&mut *transaction)
            .await?;
        let pending: i64 =
            pg_query_scalar("SELECT COUNT(*) FROM host_device_logins WHERE status = 'pending'")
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
                pg_query_scalar("SELECT 1 FROM host_device_logins WHERE code_hash = $1")
                    .bind(code_hash.as_slice())
                    .fetch_optional(&mut *transaction)
                    .await?;
            let device_taken: Option<i64> =
                pg_query_scalar("SELECT 1 FROM host_device_logins WHERE device_id = $1")
                    .bind(&device)
                    .fetch_optional(&mut *transaction)
                    .await?;
            if taken.is_none() && device_taken.is_none() {
                break (device, code);
            }
        };
        let expires_at =
            now.saturating_add(i64::try_from(DEVICE_TTL.as_micros()).unwrap_or(i64::MAX));
        pg_query(
            "INSERT INTO host_device_logins \
             (device_id, code_hash, poll_hash, token_hash, client_name, status, account_id, \
              expires_at, created_at) VALUES ($1, $2, $3, $4, $5, 'pending', NULL, $6, $7)",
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
        let row = pg_query(
            "SELECT poll_hash, token_hash, account_id, status, expires_at \
             FROM host_device_logins WHERE device_id = $1",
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
                let live = pg_query(
                    "SELECT a.id, a.email, a.username, a.display_name, a.is_operator, \
                           a.space_quota, a.status, a.email_verified, a.created_at \
                     FROM host_sessions s JOIN host_accounts a ON a.id = s.account_id \
                     WHERE s.token_hash = $1 AND a.status = 'active' \
                       AND s.last_seen > $2 AND s.created_at > $3",
                )
                .bind(token_hash.as_slice())
                .bind(now.saturating_sub(SESSION_IDLE_TTL_SECS.saturating_mul(1_000_000)))
                .bind(now.saturating_sub(SESSION_AGE_TTL_SECS.saturating_mul(1_000_000)))
                .fetch_optional(&self.pool)
                .await?;
                Ok(live
                    .map(|row| -> Result<DeviceLoginState, sqlx::Error> {
                        Ok(DeviceLoginState::Approved {
                            account: super::HostAccount::from_pg_row(&row)?,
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
        let row = pg_query(
            "SELECT client_name, expires_at FROM host_device_logins \
             WHERE code_hash = $1 AND status = 'pending'",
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
        let mut transaction = self.pool.begin().await?;
        pg_query("SELECT pg_advisory_xact_lock(734_220_010)")
            .execute(&mut *transaction)
            .await?;
        lock_account(&mut transaction, account).await?;
        let row = pg_query(
            "SELECT status, account_id, token_hash, client_name, expires_at \
             FROM host_device_logins WHERE code_hash = $1",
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
            let stored = pg_query(
                "SELECT id, email, username, display_name, is_operator, space_quota, status, \
                        email_verified, created_at FROM host_accounts WHERE id = $1",
            )
            .bind(account.to_string())
            .fetch_one(&mut *transaction)
            .await?;
            return Ok(Some(DeviceApproval {
                account: super::HostAccount::from_pg_row(&stored)?,
                already_bound: true,
            }));
        }
        if status != "pending" {
            return Ok(None);
        }
        let claimed = pg_query(
            "UPDATE host_device_logins SET status = 'approved', account_id = $1 \
             WHERE code_hash = $2 AND status = 'pending' AND expires_at > $3",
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
        let inserted = pg_query(
            "INSERT INTO host_sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen, passkey_id) \
             SELECT $1, $2, $3, 'cli', $4, $5, $6, NULL WHERE EXISTS \
             (SELECT 1 FROM host_accounts WHERE id = $7 AND status = 'active')",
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
        let stored = pg_query(
            "SELECT id, email, username, display_name, is_operator, space_quota, status, \
                    email_verified, created_at FROM host_accounts WHERE id = $1",
        )
        .bind(account.to_string())
        .fetch_one(&mut *transaction)
        .await?;
        let account = super::HostAccount::from_pg_row(&stored)?;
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
        let stored = pg_query(
            "SELECT a.id, a.email, a.username, a.display_name, a.is_operator, a.space_quota, \
                    a.status, a.email_verified, a.created_at \
             FROM host_device_logins l JOIN host_accounts a ON a.id = l.account_id \
             WHERE l.code_hash = $1 AND l.status = 'approved' AND l.account_id = $2 \
               AND l.expires_at > $3",
        )
        .bind(device_code_hash(code).as_slice())
        .bind(account.to_string())
        .bind(now)
        .fetch_optional(&self.pool)
        .await?;
        stored
            .map(|row| {
                Ok(DeviceApproval {
                    account: super::HostAccount::from_pg_row(&row)?,
                    already_bound: true,
                })
            })
            .transpose()
    }

    /// Declines a pending code.
    pub async fn deny_device_login(&self, code: &str, now: i64) -> Result<bool, HostError> {
        let denied = pg_query(
            "UPDATE host_device_logins SET status = 'denied' \
             WHERE code_hash = $1 AND status = 'pending' AND expires_at > $2",
        )
        .bind(device_code_hash(code).as_slice())
        .bind(now)
        .execute(&self.pool)
        .await?;
        Ok(denied.rows_affected() == 1)
    }
}

/// Serializes Authenticator changes with password Session insertion.
async fn lock_account(transaction: &mut sqlx::PgConnection, account: Id) -> Result<(), HostError> {
    pg_query("SELECT id FROM host_accounts WHERE id = $1 FOR UPDATE")
        .bind(account.to_string())
        .fetch_optional(&mut *transaction)
        .await?;
    Ok(())
}

/// Inserts the ordinary Session attributed to a verified passkey.
async fn insert_passkey_session(
    transaction: &mut sqlx::postgres::PgConnection,
    account: Id,
    credential_id: &[u8],
    kind: &str,
    name: &str,
    token_hash: &[u8; 32],
) -> Result<HostSession, HostError> {
    let id = Id::new();
    let now = Timestamp::now().as_microseconds();
    let inserted = pg_query(
        "INSERT INTO host_sessions \
         (id, token_hash, account_id, kind, name, created_at, last_seen, passkey_id) \
         SELECT $1, $2, $3, $4, $5, $6, $7, $8 WHERE EXISTS \
         (SELECT 1 FROM host_accounts WHERE id = $9 AND status = 'active')",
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
    inserted_session(
        inserted.rows_affected(),
        id,
        account,
        Some(credential_id),
        kind,
        name,
        now,
    )
}

#[cfg(test)]
mod tests {
    use neha::id::Id;

    use super::HostError;

    #[tokio::test]
    async fn postgres_control_plane_security_storage_contract() {
        let Some(url) = neha_space::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = neha_space::postgres::test_pool(&url)
            .await
            .expect("a PostgreSQL fixture");
        let store = crate::hosting::HostStore::open_postgres((*pool).clone())
            .await
            .expect("the PostgreSQL Host store");
        crate::hosting::store::security_tests::passkey_contract(&store).await;
        crate::hosting::store::security_tests::authenticator_contract(&store).await;
        crate::hosting::store::security_tests::device_login_contract(&store).await;
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_session_issuance_rechecks_the_disabled_account() {
        let Some(url) = neha_space::postgres::test_database_url() else {
            return;
        };
        let (pool, _schema) = neha_space::postgres::test_pool(&url)
            .await
            .expect("a PostgreSQL fixture");
        let store = crate::hosting::HostStore::open_postgres((*pool).clone())
            .await
            .expect("the PostgreSQL Host store");
        let account = store
            .create_local_account("disabled", "Disabled", "hash", false, 1)
            .await
            .expect("the Account");
        let session = store
            .create_session(account.id, "browser", "Web", &[31; 32])
            .await
            .expect("the Session");
        store
            .add_passkey(account.id, session.id, b"credential", "{}", None)
            .await
            .expect("the passkey");
        let device = store
            .begin_device_login(
                neha::time::Timestamp::now().as_microseconds(),
                "CLI",
                &[32; 32],
                &[33; 32],
            )
            .await
            .expect("the device login");
        store
            .disable_account(account.id)
            .await
            .expect("disable the Account");
        assert!(matches!(
            store
                .finish_passkey_sign_in(
                    account.id,
                    b"credential",
                    "browser",
                    "Web",
                    &[34; 32],
                    Box::new(|_| Ok(None)),
                )
                .await,
            Err(HostError::AccountDisabled)
        ));
        assert!(matches!(
            store
                .approve_device_login(
                    &device.code,
                    account.id,
                    neha::time::Timestamp::now().as_microseconds(),
                )
                .await,
            Err(HostError::AccountDisabled)
        ));
        pool.close().await;
    }

    #[tokio::test]
    async fn postgres_offline_recovery_clears_sessions_and_handoffs() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            return;
        };
        let (pool, _schema) = neha_space::postgres::test_pool(&url)
            .await
            .expect("a PostgreSQL fixture");
        let store = crate::hosting::HostStore::open_postgres((*pool).clone())
            .await
            .expect("the PostgreSQL Host store");
        let account = store
            .create_local_account("ada", "Ada", "old-hash", true, 1)
            .await
            .expect("the Account");
        let session = store
            .create_session(account.id, "cli", "Terminal", &[7; 32])
            .await
            .expect("the Session");
        let space = store
            .insert_space(Id::new(), "home", "Home", account.id)
            .await
            .expect("the Space");
        store
            .activate_space(space.id)
            .await
            .expect("the active Space");
        store
            .ensure_space_member(space.id, account.id, "owner")
            .await
            .expect("the Owner Membership");
        let now = neha::time::Timestamp::now().as_microseconds();
        store
            .create_handoff(&[8; 32], space.id, account.id, session.id, now + 60_000_000)
            .await
            .expect("the handoff");
        store
            .put_authenticator(account.id, b"sealed-seed", now)
            .await
            .expect("the Authenticator");

        let recovered = store
            .recover_password_offline(account.id, "new-hash")
            .await
            .expect("the password recovery")
            .expect("a known Account");
        assert_eq!(recovered.revoked.sessions, vec![session.id]);
        assert!(!recovered.removed_authenticator);
        assert_eq!(recovered.revoked_handoffs, 1);
        assert_eq!(
            store
                .account_password_hash(account.id)
                .await
                .expect("the stored hash")
                .as_deref(),
            Some("new-hash")
        );
        assert!(
            store
                .authenticator(account.id)
                .await
                .expect("the Authenticator")
                .is_some()
        );
        assert!(
            store
                .sessions_for(account.id)
                .await
                .expect("the Sessions")
                .is_empty()
        );
        assert!(
            store
                .consume_handoff(&[8; 32], space.id)
                .await
                .expect("the handoff read")
                .is_none()
        );

        let recovered = store
            .recover_authenticator_offline(account.id)
            .await
            .expect("the Authenticator recovery")
            .expect("a known Account");
        assert!(recovered.removed_authenticator);
        assert!(
            store
                .authenticator(account.id)
                .await
                .expect("the Authenticator")
                .is_none()
        );
        assert!(
            store
                .recover_authenticator_offline(Id::new())
                .await
                .expect("a missing Account")
                .is_none()
        );
        pool.close().await;
    }
}
