//! Unified SQLite + PostgreSQL storage for Control Plane passkeys,
//! Authenticators, and device logins.

use std::time::Duration;

use neha::id::Id;
use neha::identity::{MAX_PENDING_PAIRINGS, PAIRING_TTL_SECS};
use neha::time::Timestamp;
use neha_sql::db::{DbExec, LockKey, is_unique_violation};
use subtle::ConstantTimeEq as _;

use super::accounts::lock_account;
use super::rows::{
    account_from_row, authenticator_from_row, inserted_session, passkey_from_row,
    passkey_insert_error, passkey_limit, passkey_view_from_row,
};
use super::sessions::delete_space_sessions_for_hosts;
use super::{
    DeviceApproval, DeviceLoginPreview, DeviceLoginStart, DeviceLoginState, HostAuthenticator,
    HostError, HostPasskey, HostPasskeyUpdate, HostSession, HostStore, SessionRevocation,
    device_code_hash, hash_token, liveness_cutoffs, random_device_code, random_device_id,
};

/// The fixed lifetime of a CLI device code.
const DEVICE_TTL: Duration = Duration::from_secs(PAIRING_TTL_SECS as u64);

impl HostStore {
    /// Adds one passkey for a live Session, enforcing the Account's limit.
    pub async fn add_passkey(
        &self,
        account: Id,
        session: Id,
        credential_id: &[u8],
        passkey_json: &str,
        name: Option<&str>,
    ) -> Result<HostPasskey, HostError> {
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        lock_account(&mut exec, account).await?;
        let now = Timestamp::now().as_microseconds();
        let (idle, aged) = liveness_cutoffs(now);
        let account_str = account.to_string();
        let session_str = session.to_string();

        let mut q = exec.sql();
        q.push(
            "INSERT INTO host_passkeys \
             (credential_id, account_id, passkey_json, name, created_at) \
             SELECT ",
        )
        .bind(credential_id)
        .push(", ")
        .bind(&account_str)
        .push(", ")
        .bind(passkey_json)
        .push(", ")
        .bind(name)
        .push(", ")
        .bind(now)
        .push(
            " WHERE EXISTS (SELECT 1 FROM host_sessions \
                            WHERE id = ",
        )
        .bind(&session_str)
        .push(" AND account_id = ")
        .bind(&account_str)
        .push(" AND last_seen > ")
        .bind(idle)
        .push(" AND created_at > ")
        .bind(aged)
        .push(") AND (SELECT COUNT(*) FROM host_passkeys WHERE account_id = ")
        .bind(&account_str)
        .push(") < ")
        .bind(passkey_limit());

        match exec.execute(q).await {
            Ok(1) => {}
            Ok(_) => {
                let mut q = exec.sql();
                q.push(
                    "SELECT \
                       (SELECT COUNT(*) FROM host_sessions \
                        WHERE id = ",
                )
                .bind(&session_str)
                .push(" AND account_id = ")
                .bind(&account_str)
                .push(" AND last_seen > ")
                .bind(idle)
                .push(" AND created_at > ")
                .bind(aged)
                .push("), (SELECT COUNT(*) FROM host_passkeys WHERE account_id = ")
                .bind(&account_str)
                .push(")");
                let row = exec.fetch_one(q).await?;
                let live = row.col_i64(0)?;
                let count = row.col_i64(1)?;
                return Err(passkey_insert_error(live, count));
            }
            Err(error) if is_unique_violation(&error) => {
                return Err(HostError::PasskeyTaken);
            }
            Err(error) => return Err(error.into()),
        }
        tx.commit().await?;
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
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT credential_id, account_id, passkey_json, name, created_at \
             FROM host_passkeys WHERE account_id = ",
        )
        .bind(account)
        .push(" ORDER BY created_at DESC, credential_id ASC");
        let rows = exec.fetch_all(q).await?;
        let keys = rows
            .iter()
            .map(passkey_from_row)
            .collect::<Result<Vec<_>, _>>()?;
        Ok(keys)
    }

    /// Returns one Account's stored passkey matching `credential_id`, if any.
    pub async fn passkey_for_credential(
        &self,
        account: Id,
        credential_id: &[u8],
    ) -> Result<Option<HostPasskey>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT credential_id, account_id, passkey_json, name, created_at \
             FROM host_passkeys WHERE credential_id = ",
        )
        .bind(credential_id)
        .push(" AND account_id = ")
        .bind(account);
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        Ok(Some(passkey_from_row(&row)?))
    }

    /// Returns passkey metadata with live Session counts.
    pub async fn passkey_views(
        &self,
        account: Id,
        current_session: Id,
    ) -> Result<Vec<crate::passkey::PasskeyView>, HostError> {
        let now = Timestamp::now().as_microseconds();
        let (idle, aged) = liveness_cutoffs(now);
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT p.credential_id, p.name, p.created_at, \
                    EXISTS (SELECT 1 FROM host_sessions s WHERE s.id = ",
        )
        .bind(current_session)
        .push(
            " AND s.account_id = p.account_id AND s.passkey_id = p.credential_id \
              AND s.last_seen > ",
        )
        .bind(idle)
        .push(" AND s.created_at > ")
        .bind(aged)
        .push(
            ") AS current_session, \
                    (SELECT COUNT(*) FROM host_sessions s WHERE s.account_id = p.account_id \
                     AND s.passkey_id = p.credential_id \
                     AND s.last_seen > ",
        )
        .bind(idle)
        .push(" AND s.created_at > ")
        .bind(aged)
        .push(
            ") AS session_count \
             FROM host_passkeys p WHERE p.account_id = ",
        )
        .bind(account)
        .push(" ORDER BY p.created_at DESC, p.credential_id ASC");
        let rows = exec.fetch_all(q).await?;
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
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        lock_account(&mut exec, account).await?;
        let now = Timestamp::now().as_microseconds();
        let (idle, aged) = liveness_cutoffs(now);
        let account_str = account.to_string();

        let mut q = exec.sql();
        q.push("SELECT 1 FROM host_sessions WHERE id = ")
            .bind(session)
            .push(" AND account_id = ")
            .bind(&account_str)
            .push(" AND last_seen > ")
            .bind(idle)
            .push(" AND created_at > ")
            .bind(aged);
        if exec.fetch_optional(q).await?.is_none() {
            return Err(HostError::SessionEnded);
        }

        let mut q = exec.sql();
        q.push("UPDATE host_passkeys SET name = ")
            .bind(name)
            .push(" WHERE credential_id = ")
            .bind(credential_id)
            .push(" AND account_id = ")
            .bind(&account_str);
        let renamed = exec.execute(q).await?;
        tx.commit().await?;
        Ok(renamed == 1)
    }

    /// Removes a passkey and every Session it signed in, with their Spaces.
    pub async fn remove_passkey(
        &self,
        account: Id,
        credential_id: &[u8],
    ) -> Result<Option<SessionRevocation>, HostError> {
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        lock_account(&mut exec, account).await?;
        let account_str = account.to_string();

        let mut q = exec.sql();
        q.push("DELETE FROM host_passkeys WHERE credential_id = ")
            .bind(credential_id)
            .push(" AND account_id = ")
            .bind(&account_str);
        let removed = exec.execute(q).await?;
        if removed != 1 {
            tx.commit().await?;
            return Ok(None);
        }

        let mut q = exec.sql();
        q.push("DELETE FROM host_sessions WHERE account_id = ")
            .bind(&account_str)
            .push(" AND passkey_id = ")
            .bind(credential_id)
            .push(" RETURNING id");
        let rows = exec.fetch_all(q).await?;
        let mut sessions: Vec<Id> = Vec::with_capacity(rows.len());
        for row in rows {
            sessions.push(row.col_id(0)?);
        }
        let credentials = if sessions.is_empty() {
            Vec::new()
        } else {
            delete_space_sessions_for_hosts(&mut exec, &sessions).await?
        };
        tx.commit().await?;
        let revoked = SessionRevocation {
            account_id: account,
            sessions,
            credentials,
        };
        self.forget_touched_sessions(&revoked.sessions);
        Ok(Some(revoked))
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
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        lock_account(&mut exec, account).await?;
        let account_str = account.to_string();

        let mut q = exec.sql();
        q.push("SELECT passkey_json FROM host_passkeys WHERE credential_id = ")
            .bind(credential_id)
            .push(" AND account_id = ")
            .bind(&account_str);
        let Some(stored) = exec.fetch_opt_str(q).await? else {
            return Err(HostError::PasskeyMissing);
        };
        if let Some(state) = update(&stored)? {
            let mut q = exec.sql();
            q.push("UPDATE host_passkeys SET passkey_json = ")
                .bind(state)
                .push(" WHERE credential_id = ")
                .bind(credential_id)
                .push(" AND account_id = ")
                .bind(&account_str);
            let moved = exec.execute(q).await?;
            if moved != 1 {
                return Err(HostError::PasskeyMissing);
            }
        }
        let session =
            insert_passkey_session(&mut exec, account, credential_id, kind, name, token_hash)
                .await?;
        tx.commit().await?;
        Ok(session)
    }

    /// Returns one Account's sealed Authenticator row.
    pub async fn authenticator(&self, account: Id) -> Result<Option<HostAuthenticator>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT account_id, sealed_seed, confirmed, last_step, updated_at \
             FROM host_authenticators WHERE account_id = ",
        )
        .bind(account);
        let row = exec.fetch_optional(q).await?;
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
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        lock_account(&mut exec, account).await?;
        let mut q = exec.sql();
        q.push(
            "INSERT INTO host_authenticators \
             (account_id, sealed_seed, confirmed, last_step, updated_at) \
             VALUES (",
        )
        .bind(account)
        .push(", ")
        .bind(sealed_seed)
        .push(", 0, NULL, ")
        .bind(updated_at)
        .push(") ON CONFLICT (account_id) DO NOTHING");
        let stored = exec.execute(q).await?;
        tx.commit().await?;
        Ok(stored == 1)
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
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        lock_account(&mut exec, account).await?;
        let mut q = exec.sql();
        q.push("UPDATE host_authenticators SET confirmed = 1, last_step = ")
            .bind(step)
            .push(", updated_at = ")
            .bind(updated_at)
            .push(" WHERE account_id = ")
            .bind(account)
            .push(" AND confirmed = 0 AND sealed_seed = ")
            .bind(sealed_seed)
            .push(" AND (last_step IS NULL OR last_step < ")
            .bind(step)
            .push(")");
        let confirmed = exec.execute(q).await?;
        tx.commit().await?;
        Ok(confirmed == 1)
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
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        lock_account(&mut exec, account).await?;
        let mut q = exec.sql();
        q.push("DELETE FROM host_authenticators WHERE account_id = ")
            .bind(account)
            .push(" AND (")
            .bind(sealed_seed)
            .push(" IS NULL OR (sealed_seed = ")
            .bind(sealed_seed)
            .push(" AND (last_step IS NULL OR last_step < ")
            .bind(step)
            .push(")))");
        let removed = exec.execute(q).await?;
        tx.commit().await?;
        Ok(removed != 0)
    }

    /// Advances the confirmed seed's accepted step when `step` is newer.
    pub async fn consume_authenticator_step(
        &self,
        account: Id,
        sealed_seed: &[u8],
        step: u64,
    ) -> Result<bool, HostError> {
        let step = i64::try_from(step).unwrap_or(i64::MAX);
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        lock_account(&mut exec, account).await?;
        let mut q = exec.sql();
        q.push("UPDATE host_authenticators SET last_step = ")
            .bind(step)
            .push(", updated_at = ")
            .bind(Timestamp::now().as_microseconds())
            .push(" WHERE account_id = ")
            .bind(account)
            .push(" AND confirmed = 1 AND sealed_seed = ")
            .bind(sealed_seed)
            .push(" AND (last_step IS NULL OR last_step < ")
            .bind(step)
            .push(")");
        let consumed = exec.execute(q).await?;
        tx.commit().await?;
        Ok(consumed == 1)
    }

    /// Returns whether an Account has a confirmed Authenticator.
    pub async fn has_authenticator(&self, account: Id) -> Result<bool, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT 1 FROM host_authenticators WHERE account_id = ")
            .bind(account)
            .push(" AND confirmed = 1");
        Ok(exec.fetch_optional(q).await?.is_some())
    }

    /// Returns whether an Account has at least one bound passkey.
    pub async fn has_passkey(&self, account: Id) -> Result<bool, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT 1 FROM host_passkeys WHERE account_id = ")
            .bind(account)
            .push(" LIMIT 1");
        Ok(exec.fetch_optional(q).await?.is_some())
    }

    /// Returns every Account with a confirmed Authenticator.
    pub async fn confirmed_authenticators(&self) -> Result<Vec<Id>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT account_id FROM host_authenticators WHERE confirmed = 1");
        let rows = exec.fetch_all(q).await?;
        rows.into_iter()
            .map(|row| {
                row.col_str(0)?
                    .parse()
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
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        lock_account(&mut exec, account).await?;
        let account_str = account.to_string();

        let mut q = exec.sql();
        q.push("SELECT a.password_hash, a.status, a.email FROM host_accounts a WHERE a.id = ")
            .bind(&account_str);
        let Some(row) = exec.fetch_optional(q).await? else {
            return Err(HostError::SignInChanged);
        };
        let current = row.get_str("password_hash")?;
        let status = row.get_str("status")?;
        let email = row.get_opt_str("email")?;
        if status != "active"
            || current != password_hash
            || expected_email.is_some_and(|expected| email.as_deref() != Some(expected))
        {
            return Err(HostError::SignInChanged);
        }

        let mut q = exec.sql();
        q.push("SELECT sealed_seed, confirmed FROM host_authenticators WHERE account_id = ")
            .bind(&account_str);
        let Some(seed_row) = exec.fetch_optional(q).await? else {
            return Err(HostError::SignInChanged);
        };
        let stored = seed_row.get_bytes("sealed_seed")?;
        let confirmed = seed_row.get_flag("confirmed")?;
        if !confirmed || stored != sealed_seed {
            return Err(HostError::SignInChanged);
        }

        let mut q = exec.sql();
        q.push("UPDATE host_authenticators SET last_step = ")
            .bind(step)
            .push(", updated_at = ")
            .bind(Timestamp::now().as_microseconds())
            .push(" WHERE account_id = ")
            .bind(&account_str)
            .push(" AND confirmed = 1 AND sealed_seed = ")
            .bind(sealed_seed)
            .push(" AND (last_step IS NULL OR last_step < ")
            .bind(step)
            .push(")");
        let consumed = exec.execute(q).await?;
        if consumed != 1 {
            return Err(HostError::InvalidCode);
        }

        let id = Id::new();
        let now = Timestamp::now().as_microseconds();
        let mut q = exec.sql();
        q.push(
            "INSERT INTO host_sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen, passkey_id) \
             VALUES (",
        )
        .bind(id)
        .push(", ")
        .bind(token_hash)
        .push(", ")
        .bind(&account_str)
        .push(", ")
        .bind(kind)
        .push(", ")
        .bind(name)
        .push(", ")
        .bind(now)
        .push(", ")
        .bind(now)
        .push(", NULL)");
        exec.execute(q).await?;
        tx.commit().await?;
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
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        exec.lock(LockKey::HostDeviceLogin).await?;

        let mut q = exec.sql();
        q.push("SELECT 1 FROM host_sessions WHERE token_hash = ")
            .bind(token_hash)
            .push(" UNION ALL SELECT 1 FROM host_device_logins WHERE token_hash = ")
            .bind(token_hash)
            .push(" LIMIT 1");
        if exec.fetch_optional(q).await?.is_some() {
            return Err(HostError::TokenTaken);
        }

        let mut q = exec.sql();
        q.push("DELETE FROM host_device_logins WHERE status = 'pending' AND expires_at <= ")
            .bind(now);
        exec.execute(q).await?;

        let mut q = exec.sql();
        q.push("SELECT COUNT(*) FROM host_device_logins WHERE status = 'pending'");
        let pending = exec.fetch_i64(q).await?;
        if pending >= MAX_PENDING_PAIRINGS {
            return Err(HostError::DeviceCapacity);
        }

        let (device, code) = loop {
            let device = random_device_id();
            let code = random_device_code();
            let code_hash = device_code_hash(&code);

            let mut q = exec.sql();
            q.push("SELECT 1 FROM host_device_logins WHERE code_hash = ")
                .bind(&code_hash);
            let taken = exec.fetch_optional(q).await?;

            let mut q = exec.sql();
            q.push("SELECT 1 FROM host_device_logins WHERE device_id = ")
                .bind(&device);
            let device_taken = exec.fetch_optional(q).await?;

            if taken.is_none() && device_taken.is_none() {
                break (device, code);
            }
        };

        let expires_at =
            now.saturating_add(i64::try_from(DEVICE_TTL.as_micros()).unwrap_or(i64::MAX));
        let code_hash = device_code_hash(&code);
        let mut q = exec.sql();
        q.push(
            "INSERT INTO host_device_logins \
             (device_id, code_hash, poll_hash, token_hash, client_name, status, account_id, \
              expires_at, created_at) VALUES (",
        )
        .bind(&device)
        .push(", ")
        .bind(&code_hash)
        .push(", ")
        .bind(poll_hash)
        .push(", ")
        .bind(token_hash)
        .push(", ")
        .bind(client)
        .push(", 'pending', NULL, ")
        .bind(expires_at)
        .push(", ")
        .bind(now)
        .push(")");
        exec.execute(q).await?;
        tx.commit().await?;
        Ok(DeviceLoginStart { device, code })
    }

    /// Polls one device login with its plaintext polling secret.
    pub async fn poll_device_login(
        &self,
        device: &str,
        secret: &str,
        now: i64,
    ) -> Result<Option<DeviceLoginState>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT poll_hash, token_hash, account_id, status, expires_at \
             FROM host_device_logins WHERE device_id = ",
        )
        .bind(device);
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        let expected = row.get_bytes("poll_hash")?;
        let supplied = hash_token(secret);
        if !bool::from(expected.as_slice().ct_eq(supplied.as_slice())) {
            return Ok(None);
        }
        let expires_at = row.get_i64("expires_at")?;
        if now >= expires_at {
            return Ok(None);
        }
        match row.get_str("status")?.as_str() {
            "denied" => Ok(Some(DeviceLoginState::Denied)),
            "approved" => {
                let token_hash = row.get_bytes("token_hash")?;
                let (idle, aged) = liveness_cutoffs(now);
                let mut q = exec.sql();
                q.push(
                    "SELECT a.id, a.email, a.username, a.display_name, a.is_operator, \
                            a.space_quota, a.status, a.email_verified, a.created_at \
                     FROM host_sessions s JOIN host_accounts a ON a.id = s.account_id \
                     WHERE s.token_hash = ",
                )
                .bind(&token_hash)
                .push(" AND a.status = 'active' AND s.last_seen > ")
                .bind(idle)
                .push(" AND s.created_at > ")
                .bind(aged);
                let live = exec.fetch_optional(q).await?;
                Ok(live
                    .map(|row| -> Result<DeviceLoginState, sqlx::Error> {
                        Ok(DeviceLoginState::Approved {
                            account: account_from_row(&row)?,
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
        let code_hash = device_code_hash(code);
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT client_name, expires_at FROM host_device_logins \
             WHERE code_hash = ",
        )
        .bind(&code_hash)
        .push(" AND status = 'pending'");
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        let expires_at = row.get_i64("expires_at")?;
        if now >= expires_at {
            return Ok(None);
        }
        Ok(Some(DeviceLoginPreview {
            client: row.get_str("client_name")?,
            expires_in: u64::try_from((expires_at - now) / 1_000_000).unwrap_or_default(),
            client_kind: None,
            invitation: false,
            space: None,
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
        let account_str = account.to_string();
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        exec.lock(LockKey::HostDeviceLogin).await?;
        lock_account(&mut exec, account).await?;

        let mut q = exec.sql();
        q.push(
            "SELECT status, account_id, token_hash, client_name, expires_at \
             FROM host_device_logins WHERE code_hash = ",
        )
        .bind(&code_hash);
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        let expires_at = row.get_i64("expires_at")?;
        if now >= expires_at {
            return Ok(None);
        }
        let status = row.get_str("status")?;
        let owner = row.get_opt_str("account_id")?;
        if status == "approved" {
            if owner.as_deref() != Some(account_str.as_str()) {
                return Ok(None);
            }
            let mut q = exec.sql();
            q.push(
                "SELECT id, email, username, display_name, is_operator, space_quota, status, \
                        email_verified, created_at FROM host_accounts WHERE id = ",
            )
            .bind(&account_str);
            let stored = exec.fetch_one(q).await?;
            return Ok(Some(DeviceApproval {
                account: account_from_row(&stored)?,
                already_bound: true,
            }));
        }
        if status != "pending" {
            return Ok(None);
        }

        let mut q = exec.sql();
        q.push("UPDATE host_device_logins SET status = 'approved', account_id = ")
            .bind(&account_str)
            .push(" WHERE code_hash = ")
            .bind(&code_hash)
            .push(" AND status = 'pending' AND expires_at > ")
            .bind(now);
        let claimed = exec.execute(q).await?;
        if claimed != 1 {
            return Ok(None);
        }

        let token_hash = row.get_bytes("token_hash")?;
        let client = row.get_str("client_name")?;
        let mut q = exec.sql();
        q.push(
            "INSERT INTO host_sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen, passkey_id) \
             SELECT ",
        )
        .bind(Id::new())
        .push(", ")
        .bind(&token_hash)
        .push(", ")
        .bind(&account_str)
        .push(", 'cli', ")
        .bind(&client)
        .push(", ")
        .bind(now)
        .push(", ")
        .bind(now)
        .push(", NULL WHERE EXISTS (SELECT 1 FROM host_accounts WHERE id = ")
        .bind(&account_str)
        .push(" AND status = 'active')");
        match exec.execute(q).await {
            Ok(1) => {}
            Ok(_) => return Err(HostError::AccountDisabled),
            Err(error) if is_unique_violation(&error) => {
                return Err(HostError::TokenTaken);
            }
            Err(error) => return Err(error.into()),
        }

        let mut q = exec.sql();
        q.push(
            "SELECT id, email, username, display_name, is_operator, space_quota, status, \
                    email_verified, created_at FROM host_accounts WHERE id = ",
        )
        .bind(&account_str);
        let stored = exec.fetch_one(q).await?;
        let account = account_from_row(&stored)?;
        tx.commit().await?;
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
        let code_hash = device_code_hash(code);
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT a.id, a.email, a.username, a.display_name, a.is_operator, a.space_quota, \
                    a.status, a.email_verified, a.created_at \
             FROM host_device_logins l JOIN host_accounts a ON a.id = l.account_id \
             WHERE l.code_hash = ",
        )
        .bind(&code_hash)
        .push(" AND l.status = 'approved' AND l.account_id = ")
        .bind(account)
        .push(" AND l.expires_at > ")
        .bind(now);
        let stored = exec.fetch_optional(q).await?;
        stored
            .map(|row| {
                Ok(DeviceApproval {
                    account: account_from_row(&row)?,
                    already_bound: true,
                })
            })
            .transpose()
    }

    /// Declines a pending code.
    pub async fn deny_device_login(&self, code: &str, now: i64) -> Result<bool, HostError> {
        let code_hash = device_code_hash(code);
        let mut tx = self.begin_write().await?;
        let mut exec = tx.exec();
        let mut q = exec.sql();
        q.push("UPDATE host_device_logins SET status = 'denied' WHERE code_hash = ")
            .bind(&code_hash)
            .push(" AND status = 'pending' AND expires_at > ")
            .bind(now);
        let denied = exec.execute(q).await?;
        tx.commit().await?;
        Ok(denied == 1)
    }
}

/// Inserts the ordinary Session attributed to a verified passkey.
async fn insert_passkey_session(
    exec: &mut DbExec<'_>,
    account: Id,
    credential_id: &[u8],
    kind: &str,
    name: &str,
    token_hash: &[u8; 32],
) -> Result<HostSession, HostError> {
    let id = Id::new();
    let now = Timestamp::now().as_microseconds();
    let account_str = account.to_string();
    let mut q = exec.sql();
    q.push(
        "INSERT INTO host_sessions \
         (id, token_hash, account_id, kind, name, created_at, last_seen, passkey_id) \
         SELECT ",
    )
    .bind(id)
    .push(", ")
    .bind(token_hash)
    .push(", ")
    .bind(&account_str)
    .push(", ")
    .bind(kind)
    .push(", ")
    .bind(name)
    .push(", ")
    .bind(now)
    .push(", ")
    .bind(now)
    .push(", ")
    .bind(credential_id)
    .push(" WHERE EXISTS (SELECT 1 FROM host_accounts WHERE id = ")
    .bind(&account_str)
    .push(" AND status = 'active')");
    let inserted = exec.execute(q).await?;
    inserted_session(inserted, id, account, Some(credential_id), kind, name, now)
}
