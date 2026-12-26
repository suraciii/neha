//! Unified SQLite + PostgreSQL storage for Host Accounts, Operator setup,
//! email verification codes, Account invitations, and offline recovery.

use std::collections::HashMap;
use std::time::Duration;

use neha::id::Id;
use neha::time::Timestamp;
use neha_sql::db::{DbExec, LockKey, batch_chunks, is_unique_violation};
use sha2::{Digest, Sha256};
use subtle::ConstantTimeEq as _;

use super::rows::{account_from_row, invitation_from_row};
use super::sessions::{
    clear_offline_credentials_in, delete_space_sessions_for_hosts, extract_session_ids,
    liveness_cutoffs,
};
use super::{
    EmailChange, HostAccount, HostError, HostInvitation, HostSession, HostStore, OfflineRecovery,
    SessionRevocation, email_change_code_purpose, hash_token, normalize_email, normalize_username,
    random_token, reset_code_purpose,
};

/// The explicit column list every `HostAccount` read expects.
pub(crate) const SELECT_ACCOUNTS: &str = "SELECT id, email, username, display_name, password_hash, \
     is_operator, space_quota, status, email_verified, created_at FROM host_accounts ";

/// Serializes per-Account mutations on PostgreSQL (no-op on SQLite under `BEGIN IMMEDIATE`).
pub(crate) async fn lock_account(exec: &mut DbExec<'_>, account: Id) -> Result<(), HostError> {
    if exec.dialect().is_postgres() {
        let mut q = exec.sql();
        q.push("SELECT id FROM host_accounts WHERE id = ")
            .bind(account)
            .for_update();
        exec.fetch_optional(q).await?;
    }
    Ok(())
}

/// Verifies and spends the newest live email code for one purpose and address.
///
/// The caller owns the transaction. In particular, a business failure after a
/// successful verification must roll back the `used_at` update with the rest
/// of its writes, while returning `Ok(false)` on a wrong guess expects the
/// caller to commit so the attempt counter advances.
pub(crate) async fn verify_code_tx(
    exec: &mut DbExec<'_>,
    purpose: &str,
    email: &str,
    code: &str,
    now: i64,
) -> Result<bool, HostError> {
    let email = normalize_email(email)?;
    let code_hash = hash_email_code(purpose, &email, code);
    let mut select = exec.sql();
    select
        .push(
            "SELECT id, code_hash, attempts, expires_at FROM email_codes \
             WHERE purpose = ",
        )
        .bind(purpose)
        .push(" AND email = ")
        .bind(&email)
        .push(" AND used_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 1")
        .for_update();
    let Some(row) = exec.fetch_optional(select).await? else {
        return Ok(false);
    };
    let attempts = row.get_i64("attempts")?;
    let expires_at = row.get_i64("expires_at")?;
    if attempts >= 5 || expires_at <= now {
        return Ok(false);
    }
    let id = row.get_str("id")?;
    let stored_hash = row.get_bytes("code_hash")?;
    if !bool::from(stored_hash.as_slice().ct_eq(code_hash.as_slice())) {
        let mut bump = exec.sql();
        bump.push("UPDATE email_codes SET attempts = ")
            .bind(attempts + 1)
            .push(" WHERE id = ")
            .bind(&id);
        exec.execute(bump).await?;
        return Ok(false);
    }
    let mut spend = exec.sql();
    spend
        .push("UPDATE email_codes SET used_at = ")
        .bind(now)
        .push(" WHERE id = ")
        .bind(&id);
    exec.execute(spend).await?;
    Ok(true)
}

/// Links one external identity to the Account a registration just created.
///
/// The insert runs inside the transaction that creates the Account, so a
/// registration through an identity provider either links the identity or
/// creates nothing.
pub(crate) async fn link_registered_identity(
    exec: &mut DbExec<'_>,
    account: Id,
    identity: Option<(&str, &str)>,
    email: Option<&str>,
    now: i64,
) -> Result<(), HostError> {
    let Some((provider_id, subject)) = identity else {
        return Ok(());
    };
    let mut link = exec.sql();
    link.insert_unscoped("host_account_identities")
        .col("id", Id::new())
        .col("account_id", account)
        .col("provider_id", provider_id)
        .col("subject", subject)
        .col("email", email)
        .col("created_at", now)
        .finish();
    exec.execute(link).await.map_err(|error| {
        if is_unique_violation(&error) {
            HostError::IdentityTaken
        } else {
            error.into()
        }
    })?;
    Ok(())
}

impl HostStore {
    /// Returns whether any account exists.
    pub async fn has_accounts(&self) -> Result<bool, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT COUNT(*) FROM host_accounts");
        Ok(exec.fetch_i64(q).await? > 0)
    }

    /// Stores the one-time token that creates the first Operator.
    pub async fn create_operator_token(
        &self,
        token_hash: &[u8; 32],
        expires_at: i64,
    ) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            // One live setup token at a time: a restart with no Account replaces
            // the old one instead of leaving several that can each create one.
            let mut clear = exec.sql();
            clear.push("DELETE FROM operator_tokens WHERE used_at IS NULL");
            exec.execute(clear).await?;

            let mut insert = exec.sql();
            insert
                .insert_unscoped("operator_tokens")
                .col("token_hash", token_hash)
                .col("expires_at", expires_at)
                .finish()
                .push(" ON CONFLICT (token_hash) DO UPDATE SET expires_at = excluded.expires_at, used_at = NULL");
            exec.execute(insert).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Checks, without spending anything, whether setup can run.
    pub async fn setup_ready(&self, token_hash: &[u8; 32]) -> Result<(), HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut count_q = exec.sql();
        count_q.push("SELECT COUNT(*) FROM host_accounts");
        if exec.fetch_i64(count_q).await? > 0 {
            return Err(HostError::AlreadyInitialized);
        }
        let now = Timestamp::now().as_microseconds();
        let mut token_q = exec.sql();
        token_q
            .push("SELECT 1 FROM operator_tokens WHERE token_hash = ")
            .bind(token_hash)
            .push(" AND used_at IS NULL AND expires_at > ")
            .bind(now);
        if exec.fetch_optional(token_q).await?.is_none() {
            return Err(HostError::Token);
        }
        Ok(())
    }

    /// Returns whether an unused, unexpired setup token currently exists.
    pub async fn has_active_operator_token(&self) -> Result<bool, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let now = Timestamp::now().as_microseconds();
        let mut q = exec.sql();
        q.push("SELECT 1 FROM operator_tokens WHERE used_at IS NULL AND expires_at > ")
            .bind(now)
            .push(" LIMIT 1");
        Ok(exec.fetch_optional(q).await?.is_some())
    }

    /// Returns whether a known operator token was spent or has expired.
    ///
    /// An unknown token is not reported here: setup reports it as invalid or
    /// as an already-initialized deployment depending on the account count.
    /// This answers only the replay of a token this deployment issued.
    pub async fn operator_token_unusable(&self, token_hash: &[u8; 32]) -> Result<bool, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT 1 FROM operator_tokens WHERE token_hash = ")
            .bind(token_hash)
            .push(" AND (used_at IS NOT NULL OR expires_at <= ")
            .bind(Timestamp::now().as_microseconds())
            .push(")");
        Ok(exec.fetch_optional(q).await?.is_some())
    }

    /// Claims the first Operator in one write transaction.
    ///
    /// The "no host_accounts yet" check, the one-time token, and the insert commit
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
        Self::validate_signup(email, display_name)?;
        let email = normalize_email(email)?;
        let display_name = display_name.trim();
        let id = Id::new();
        let created_at = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            exec.lock(LockKey::HostOperatorClaim).await?;
            let mut count_q = exec.sql();
            count_q.push("SELECT COUNT(*) FROM host_accounts");
            if exec.fetch_i64(count_q).await? > 0 {
                return Err(HostError::AlreadyInitialized);
            }
            let mut claim_q = exec.sql();
            claim_q
                .push("UPDATE operator_tokens SET used_at = ")
                .bind(created_at)
                .push(" WHERE token_hash = ")
                .bind(token_hash)
                .push(" AND used_at IS NULL AND expires_at > ")
                .bind(created_at);
            if exec.execute(claim_q).await? == 0 {
                return Err(HostError::Token);
            }
            let mut insert = exec.sql();
            insert
                .insert_unscoped("host_accounts")
                .col("id", id)
                .col("email", &email)
                .col("display_name", display_name)
                .col("password_hash", password_hash)
                .col("is_operator", 1_i64)
                .col("space_quota", i64::from(space_quota))
                .col("created_at", created_at)
                .finish();
            exec.execute(insert).await?;
        }
        tx.commit().await?;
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
        Self::validate_local_signup(&username, display_name)?;
        let display_name = display_name.trim();
        let id = Id::new();
        let created_at = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            exec.lock(LockKey::HostOperatorClaim).await?;
            let mut count_q = exec.sql();
            count_q.push("SELECT COUNT(*) FROM host_accounts");
            if exec.fetch_i64(count_q).await? > 0 {
                return Err(HostError::AlreadyInitialized);
            }
            let mut claim_q = exec.sql();
            claim_q
                .push("UPDATE operator_tokens SET used_at = ")
                .bind(created_at)
                .push(" WHERE token_hash = ")
                .bind(token_hash)
                .push(" AND used_at IS NULL AND expires_at > ")
                .bind(created_at);
            if exec.execute(claim_q).await? == 0 {
                return Err(HostError::Token);
            }
            let mut insert = exec.sql();
            insert
                .insert_unscoped("host_accounts")
                .col("id", id)
                .col("username", &username)
                .col("display_name", display_name)
                .col("password_hash", password_hash)
                .col("is_operator", 1_i64)
                .col("space_quota", i64::from(space_quota))
                .col("created_at", created_at)
                .finish();
            exec.execute(insert).await?;
        }
        tx.commit().await?;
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

    /// Creates one account, returning it.
    pub async fn create_account(
        &self,
        email: &str,
        display_name: &str,
        password_hash: &str,
        is_operator: bool,
        space_quota: u32,
    ) -> Result<HostAccount, HostError> {
        Self::validate_signup(email, display_name)?;
        let email = normalize_email(email)?;
        let display_name = display_name.trim();
        let id = Id::new();
        let created_at = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut insert = exec.sql();
            insert
                .insert_unscoped("host_accounts")
                .col("id", id)
                .col("email", &email)
                .col("display_name", display_name)
                .col("password_hash", password_hash)
                .col_flag("is_operator", is_operator)
                .col("space_quota", i64::from(space_quota))
                .col("created_at", created_at)
                .finish();
            exec.execute(insert).await.map_err(|error| {
                if is_unique_violation(&error) {
                    HostError::EmailTaken
                } else {
                    error.into()
                }
            })?;
        }
        tx.commit().await?;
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
        Self::validate_local_signup(&username, display_name)?;
        let display_name = display_name.trim();
        let id = Id::new();
        let created_at = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut insert = exec.sql();
            insert
                .insert_unscoped("host_accounts")
                .col("id", id)
                .col("username", &username)
                .col("display_name", display_name)
                .col("password_hash", password_hash)
                .col_flag("is_operator", is_operator)
                .col("space_quota", i64::from(space_quota))
                .col("created_at", created_at)
                .finish();
            exec.execute(insert).await.map_err(|error| {
                if is_unique_violation(&error) {
                    HostError::UsernameTaken
                } else {
                    error.into()
                }
            })?;
        }
        tx.commit().await?;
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
        let email_verified = email.is_some() && email_verified;
        if let Some(email) = email.as_deref() {
            Self::validate_signup(email, display_name)?;
        } else {
            Self::validate_local_signup(username.as_deref().unwrap_or_default(), display_name)?;
        }
        let display_name = display_name.trim();
        let id = Id::new();
        let session_id = Id::new();
        let mut tx = self.begin_write().await?;
        let now = Timestamp::now().as_microseconds();
        {
            let mut exec = tx.exec();
            if let Some(email) = &email {
                let mut existing = exec.sql();
                existing
                    .push("SELECT 1 FROM host_accounts WHERE email = ")
                    .bind(email);
                if exec.fetch_optional(existing).await?.is_some() {
                    return Err(HostError::EmailTaken);
                }
            }
            if let Some(username) = &username {
                let mut existing = exec.sql();
                existing
                    .push("SELECT 1 FROM host_accounts WHERE ")
                    .lower_username("username")
                    .push(" = ")
                    .bind(username);
                if exec.fetch_optional(existing).await?.is_some() {
                    return Err(HostError::UsernameTaken);
                }
            }
            if let Some((purpose, code)) = email_otp {
                let Some(email) = email.as_deref() else {
                    return Err(HostError::Invalid(
                        "the email code is not valid or has expired".to_owned(),
                    ));
                };
                if !verify_code_tx(&mut exec, purpose, email, code, now).await? {
                    return Err(HostError::Invalid(
                        "the email code is not valid or has expired".to_owned(),
                    ));
                }
            }
            let mut insert_account = exec.sql();
            insert_account
                .insert_unscoped("host_accounts")
                .col("id", id)
                .col("email", email.as_deref())
                .col("username", username.as_deref())
                .col("display_name", display_name)
                .col("password_hash", password_hash)
                .col("is_operator", 0_i64)
                .col("space_quota", i64::from(space_quota))
                .col_flag("email_verified", email_verified)
                .col("created_at", now)
                .finish();
            exec.execute(insert_account).await.map_err(|error| {
                if is_unique_violation(&error) {
                    if email.is_some() && username.is_none() {
                        HostError::EmailTaken
                    } else {
                        HostError::UsernameTaken
                    }
                } else {
                    error.into()
                }
            })?;
            let mut insert_session = exec.sql();
            insert_session
                .insert_unscoped("host_sessions")
                .col("id", session_id)
                .col("token_hash", session_hash)
                .col("account_id", id)
                .col("kind", client_kind)
                .col("name", client_name)
                .col("created_at", now)
                .col("last_seen", now)
                .finish();
            exec.execute(insert_session).await?;
        }
        tx.commit().await?;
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

    /// Returns the account one email names, with its password hash.
    pub async fn account_by_email(
        &self,
        email: &str,
    ) -> Result<Option<(HostAccount, String)>, HostError> {
        let email = normalize_email(email)?;
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(SELECT_ACCOUNTS).push("WHERE email = ").bind(&email);
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        let hash = row.get_str("password_hash")?;
        Ok(Some((account_from_row(&row)?, hash)))
    }

    /// Returns the Account one username names, with its password hash.
    pub async fn account_by_username(
        &self,
        username: &str,
    ) -> Result<Option<(HostAccount, String)>, HostError> {
        let username = normalize_username(username)?;
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(SELECT_ACCOUNTS)
            .push("WHERE ")
            .lower_username("username")
            .push(" = ")
            .bind(&username);
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        let hash = row.get_str("password_hash")?;
        Ok(Some((account_from_row(&row)?, hash)))
    }

    /// Returns one account by identifier.
    pub async fn account(&self, account: Id) -> Result<Option<HostAccount>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(SELECT_ACCOUNTS).push("WHERE id = ").bind(account);
        let row = exec.fetch_optional(q).await?;
        row.as_ref()
            .map(account_from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Returns the first Operator Account, oldest first.
    pub async fn operator_account(&self) -> Result<Option<HostAccount>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(SELECT_ACCOUNTS)
            .push("WHERE is_operator = 1 ORDER BY created_at, id LIMIT 1");
        let row = exec.fetch_optional(q).await?;
        row.as_ref()
            .map(account_from_row)
            .transpose()
            .map_err(Into::into)
    }

    /// Returns every Account, oldest first.
    pub async fn all_accounts(&self) -> Result<Vec<HostAccount>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(SELECT_ACCOUNTS).push("ORDER BY created_at, id");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(account_from_row)
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Returns display labels (`email`, else `username`, else `display_name`)
    /// for the requested Account identifiers only.
    pub async fn account_labels_by_ids(
        &self,
        ids: &[Id],
    ) -> Result<HashMap<Id, String>, HostError> {
        if ids.is_empty() {
            return Ok(HashMap::new());
        }
        let mut unique: Vec<Id> = ids.to_vec();
        unique.sort_unstable();
        unique.dedup();
        let id_strings: Vec<String> = unique.into_iter().map(|id| id.to_string()).collect();

        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut labels = HashMap::with_capacity(id_strings.len());
        for chunk in batch_chunks(exec.dialect(), &id_strings) {
            let mut q = exec.sql();
            q.push("SELECT id, email, username, display_name FROM host_accounts WHERE id ")
                .in_strings(chunk);
            let rows = exec.fetch_all(q).await?;
            for row in rows {
                let id: Id = row
                    .get_str("id")?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))?;
                let email = row.get_opt_str("email")?;
                let username = row.get_opt_str("username")?;
                let display_name = row.get_str("display_name")?;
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
        let mut tx = self.begin_write().await?;
        let updated = {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE host_accounts SET status = ")
                .bind(status)
                .push(" WHERE id = ")
                .bind(id);
            exec.execute(q).await?
        };
        tx.commit().await?;
        Ok(updated > 0)
    }

    /// Replaces one Account's Space quota without touching its sign-in state.
    pub async fn update_account_space_quota(&self, id: Id, quota: u32) -> Result<bool, HostError> {
        let mut tx = self.begin_write().await?;
        let updated = {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE host_accounts SET space_quota = ")
                .bind(i64::from(quota))
                .push(" WHERE id = ")
                .bind(id);
            exec.execute(q).await?
        };
        tx.commit().await?;
        Ok(updated > 0)
    }

    /// Freezes one Account and removes every root Session atomically.
    pub async fn disable_account(&self, id: Id) -> Result<Vec<Id>, HostError> {
        let mut tx = self.begin_write().await?;
        let sessions = {
            let mut exec = tx.exec();
            let mut update = exec.sql();
            update
                .push("UPDATE host_accounts SET status = 'disabled' WHERE id = ")
                .bind(id);
            if exec.execute(update).await? == 0 {
                return Err(HostError::Invalid("no such Account".to_owned()));
            }
            let mut del_sessions = exec.sql();
            del_sessions
                .push("DELETE FROM host_sessions WHERE account_id = ")
                .bind(id)
                .push(" RETURNING id");
            let (_, sessions) = extract_session_ids(exec.fetch_all(del_sessions).await?)?;
            let mut del_space_sessions = exec.sql();
            del_space_sessions
                .push("DELETE FROM space_sessions WHERE account_id = ")
                .bind(id);
            exec.execute(del_space_sessions).await?;
            super::push_relay::delete_push_relay_channels_for_account(&mut exec, id).await?;
            sessions
        };
        tx.commit().await?;
        self.forget_touched_sessions(&sessions);
        Ok(sessions)
    }

    /// Returns one Account's stored password hash.
    pub async fn account_password_hash(&self, account: Id) -> Result<Option<String>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT password_hash FROM host_accounts WHERE id = ")
            .bind(account);
        Ok(exec.fetch_opt_str(q).await?)
    }

    /// Sets one Account's password hash, returning whether the Account exists.
    pub async fn set_password_hash(
        &self,
        account_id: Id,
        password_hash: &str,
    ) -> Result<bool, HostError> {
        let mut tx = self.begin_write().await?;
        let updated = {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE host_accounts SET password_hash = ")
                .bind(password_hash)
                .push(" WHERE id = ")
                .bind(account_id);
            exec.execute(q).await?
        };
        tx.commit().await?;
        Ok(updated > 0)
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
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut clear = exec.sql();
            clear
                .push("DELETE FROM email_codes WHERE purpose = ")
                .bind(purpose)
                .push(" AND email = ")
                .bind(&email)
                .push(" AND used_at IS NULL");
            exec.execute(clear).await?;

            let mut insert = exec.sql();
            insert
                .insert_unscoped("email_codes")
                .col("id", Id::new())
                .col("purpose", purpose)
                .col("email", &email)
                .col("code_hash", &code_hash)
                .col("created_at", created_at)
                .col("expires_at", expires_at)
                .finish();
            exec.execute(insert).await?;
        }
        tx.commit().await?;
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
        let mut tx = self.begin_write().await?;
        let valid = {
            let mut exec = tx.exec();
            verify_code_tx(&mut exec, purpose, &email, code, now).await?
        };
        tx.commit().await?;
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
        let mut tx = self.begin_write().await?;
        let account = 'tx: {
            let mut exec = tx.exec();
            let mut check = exec.sql();
            check
                .push("SELECT email_verified FROM host_accounts WHERE id = ")
                .bind(account_id)
                .push(" AND email = ")
                .bind(&email)
                .for_update();
            if exec.fetch_opt_i64(check).await?.is_none() {
                break 'tx None;
            }
            if !verify_code_tx(&mut exec, "account", &email, code, now).await? {
                break 'tx None;
            }
            let mut update = exec.sql();
            update
                .push("UPDATE host_accounts SET email_verified = 1 WHERE id = ")
                .bind(account_id)
                .push(" AND email = ")
                .bind(&email);
            if exec.execute(update).await? == 0 {
                break 'tx None;
            }
            let mut select = exec.sql();
            select
                .push(SELECT_ACCOUNTS)
                .push("WHERE id = ")
                .bind(account_id);
            let row = exec.fetch_one(select).await?;
            Some(account_from_row(&row)?)
        };
        tx.commit().await?;
        Ok(account)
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
        let mut tx = self.begin_write().await?;
        let valid = {
            let mut exec = tx.exec();
            let mut select = exec.sql();
            select
                .push(
                    "SELECT id, code_hash, attempts, expires_at FROM email_codes \
                     WHERE purpose = ",
                )
                .bind(purpose)
                .push(" AND email = ")
                .bind(email)
                .push(" AND used_at IS NULL ORDER BY created_at DESC, id DESC LIMIT 1")
                .for_update();
            if let Some(row) = exec.fetch_optional(select).await? {
                let attempts = row.get_i64("attempts")?;
                let expires_at = row.get_i64("expires_at")?;
                if attempts >= 5 || expires_at <= now {
                    false
                } else {
                    let id = row.get_str("id")?;
                    let stored = row.get_bytes("code_hash")?;
                    if bool::from(stored.as_slice().ct_eq(code_hash.as_slice())) {
                        true
                    } else {
                        let mut bump = exec.sql();
                        bump.push("UPDATE email_codes SET attempts = ")
                            .bind(attempts + 1)
                            .push(" WHERE id = ")
                            .bind(&id);
                        exec.execute(bump).await?;
                        false
                    }
                }
            } else {
                false
            }
        };
        tx.commit().await?;
        Ok(valid)
    }

    /// Marks an existing Account's email address as verified.
    pub async fn mark_email_verified(&self, account_id: Id) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE host_accounts SET email_verified = 1 WHERE id = ")
                .bind(account_id);
            exec.execute(q).await?;
        }
        tx.commit().await?;
        Ok(())
    }

    /// Marks one Account's address verified only while it still equals `email`.
    pub async fn mark_email_verified_for(
        &self,
        account_id: Id,
        email: &str,
    ) -> Result<bool, HostError> {
        let email = normalize_email(email)?;
        let mut tx = self.begin_write().await?;
        let updated = {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE host_accounts SET email_verified = 1 WHERE id = ")
                .bind(account_id)
                .push(" AND email = ")
                .bind(&email);
            exec.execute(q).await?
        };
        tx.commit().await?;
        Ok(updated == 1)
    }

    /// Changes a password and revokes every root and Space Session in one
    /// transaction, returning exactly the Sessions and credentials it removed.
    pub async fn reset_password(
        &self,
        account_id: Id,
        email: &str,
        code: &str,
        password_hash: &str,
    ) -> Result<Option<SessionRevocation>, HostError> {
        let email = normalize_email(email)?;
        let now = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let revoked = 'tx: {
            let mut exec = tx.exec();
            let mut check = exec.sql();
            check
                .push("SELECT email_verified FROM host_accounts WHERE id = ")
                .bind(account_id)
                .push(" AND email = ")
                .bind(&email)
                .for_update();
            let verified = exec.fetch_opt_i64(check).await?;
            if verified != Some(1)
                || !verify_code_tx(
                    &mut exec,
                    &reset_code_purpose(account_id),
                    &email,
                    code,
                    now,
                )
                .await?
            {
                break 'tx None;
            }
            let mut update = exec.sql();
            update
                .push("UPDATE host_accounts SET password_hash = ")
                .bind(password_hash)
                .push(" WHERE id = ")
                .bind(account_id)
                .push(" AND email = ")
                .bind(&email);
            if exec.execute(update).await? == 0 {
                break 'tx None;
            }
            let mut del = exec.sql();
            del.push("DELETE FROM host_sessions WHERE account_id = ")
                .bind(account_id)
                .push(" RETURNING id");
            let (removed_ids, sessions) = extract_session_ids(exec.fetch_all(del).await?)?;
            let credentials = delete_space_sessions_for_hosts(&mut exec, &removed_ids).await?;
            Some(SessionRevocation {
                account_id,
                sessions,
                credentials,
            })
        };
        tx.commit().await?;
        if let Some(revoked) = &revoked {
            self.forget_touched_sessions(&revoked.sessions);
        }
        Ok(revoked)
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
        let mut tx = self.begin_write().await?;
        let revoked = 'tx: {
            let mut exec = tx.exec();
            let now = Timestamp::now().as_microseconds();
            let (idle, aged) = liveness_cutoffs(now);
            let mut caller_q = exec.sql();
            caller_q
                .push(
                    "SELECT 1 FROM host_sessions s JOIN host_accounts a ON a.id = s.account_id \
                     WHERE s.id = ",
                )
                .bind(caller)
                .push(" AND s.account_id = ")
                .bind(account)
                .push(" AND a.status = 'active' AND s.last_seen > ")
                .bind(idle)
                .push(" AND s.created_at > ")
                .bind(aged)
                .for_update_of("s, a");
            if exec.fetch_optional(caller_q).await?.is_none() {
                return Err(HostError::Invalid(
                    "the session is no longer active".to_owned(),
                ));
            }
            let mut update = exec.sql();
            update
                .push("UPDATE host_accounts SET password_hash = ")
                .bind(new_password_hash)
                .push(" WHERE id = ")
                .bind(account)
                .push(" AND password_hash = ")
                .bind(expected_old_hash);
            if exec.execute(update).await? == 0 {
                break 'tx None;
            }
            let mut del = exec.sql();
            del.push("DELETE FROM host_sessions WHERE account_id = ")
                .bind(account)
                .push(" AND id <> ")
                .bind(caller)
                .push(" RETURNING id");
            let (removed_ids, sessions) = extract_session_ids(exec.fetch_all(del).await?)?;
            let credentials = delete_space_sessions_for_hosts(&mut exec, &removed_ids).await?;
            Some(SessionRevocation {
                account_id: account,
                sessions,
                credentials,
            })
        };
        tx.commit().await?;
        if let Some(revoked) = &revoked {
            self.forget_touched_sessions(&revoked.sessions);
        }
        Ok(revoked)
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
        let mut tx = self.begin_write().await?;
        let answer = 'tx: {
            let mut exec = tx.exec();
            // Two holders competing for one address take this lock in the same
            // order, so the loser reaches the unique index and reports a conflict
            // instead of failing a concurrent write. SQLite serializes writers.
            exec.lock(LockKey::HostEmail(&email)).await?;
            let (idle, aged) = liveness_cutoffs(now);
            let mut caller_q = exec.sql();
            caller_q
                .push(
                    "SELECT 1 FROM host_sessions s JOIN host_accounts a ON a.id = s.account_id \
                     WHERE s.id = ",
                )
                .bind(caller)
                .push(" AND s.account_id = ")
                .bind(account)
                .push(" AND a.status = 'active' AND s.last_seen > ")
                .bind(idle)
                .push(" AND s.created_at > ")
                .bind(aged)
                .for_update_of("s, a");
            if exec.fetch_optional(caller_q).await?.is_none() {
                return Err(HostError::Invalid(
                    "the session is no longer active".to_owned(),
                ));
            }
            if let Some(code) = code {
                let purpose = email_change_code_purpose(account);
                if !verify_code_tx(&mut exec, &purpose, &email, code, now).await? {
                    break 'tx None;
                }
            }
            let mut prev_q = exec.sql();
            prev_q
                .push("SELECT email, email_verified FROM host_accounts WHERE id = ")
                .bind(account);
            let Some(prev_row) = exec.fetch_optional(prev_q).await? else {
                break 'tx None;
            };
            let previous_email = prev_row.get_opt_str("email")?;
            let previous_verified = prev_row.get_flag("email_verified")?;
            // The code proves the new address, so that path always verifies.
            // A proof-free change applies only to a row that is still
            // unverified, decided under this transaction's write lock.
            let mut update = exec.sql();
            if code.is_some() {
                update
                    .push("UPDATE host_accounts SET email = ")
                    .bind(&email)
                    .push(", email_verified = 1 WHERE id = ")
                    .bind(account);
            } else {
                update
                    .push("UPDATE host_accounts SET email = ")
                    .bind(&email)
                    .push(" WHERE id = ")
                    .bind(account)
                    .push(" AND email_verified = 0");
            }
            let changed = exec.execute(update).await.map_err(|error| {
                if is_unique_violation(&error) {
                    HostError::EmailTaken
                } else {
                    error.into()
                }
            })?;
            if changed != 1 {
                break 'tx None;
            }
            let mut clear_codes = exec.sql();
            clear_codes
                .push("DELETE FROM email_codes WHERE email = ")
                .bind(previous_email.as_deref().unwrap_or_default())
                .push(" OR email = ")
                .bind(&email);
            exec.execute(clear_codes).await?;

            let mut select = exec.sql();
            select
                .push(SELECT_ACCOUNTS)
                .push("WHERE id = ")
                .bind(account);
            let updated = account_from_row(&exec.fetch_one(select).await?)?;

            let mut del = exec.sql();
            del.push("DELETE FROM host_sessions WHERE account_id = ")
                .bind(account)
                .push(" AND id <> ")
                .bind(caller)
                .push(" RETURNING id");
            let (removed_ids, sessions) = extract_session_ids(exec.fetch_all(del).await?)?;
            let credentials = delete_space_sessions_for_hosts(&mut exec, &removed_ids).await?;
            Some((
                EmailChange {
                    account: updated,
                    previous_email: previous_email.unwrap_or_default(),
                    previous_verified,
                },
                SessionRevocation {
                    account_id: account,
                    sessions,
                    credentials,
                },
            ))
        };
        tx.commit().await?;
        if let Some((_, revoked)) = &answer {
            self.forget_touched_sessions(&revoked.sessions);
        }
        Ok(answer)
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
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut insert = exec.sql();
            insert
                .insert_unscoped("account_invitations")
                .col("id", id)
                .col("token_hash", &token_hash)
                .col("quota", i64::from(quota))
                .col("created_by", created_by)
                .col("created_at", created_at)
                .col("expires_at", expires_at)
                .finish();
            exec.execute(insert).await?;
        }
        tx.commit().await?;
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
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT id, quota, created_by, created_at, expires_at, used_at, used_by \
             FROM account_invitations ORDER BY created_at DESC, id DESC",
        );
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(|row| invitation_from_row(row, now))
            .collect::<Result<_, _>>()
            .map_err(Into::into)
    }

    /// Revokes one unused Account invitation.
    pub async fn revoke_account_invitation(&self, id: Id) -> Result<bool, HostError> {
        let mut tx = self.begin_write().await?;
        let revoked = {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("DELETE FROM account_invitations WHERE id = ")
                .bind(id)
                .push(" AND used_at IS NULL");
            exec.execute(q).await?
        };
        tx.commit().await?;
        Ok(revoked > 0)
    }

    /// Returns an invitation's quota without consuming it.
    pub async fn live_invitation_quota(&self, token: &str) -> Result<Option<u32>, HostError> {
        let now = Timestamp::now().as_microseconds();
        let token_hash = hash_token(token);
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT quota FROM account_invitations WHERE token_hash = ")
            .bind(&token_hash)
            .push(" AND used_at IS NULL AND expires_at > ")
            .bind(now);
        let quota = exec.fetch_opt_i64(q).await?;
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
        identity: Option<(&str, &str)>,
    ) -> Result<HostAccount, HostError> {
        self.redeem_account_invitation_with_identifier(
            token,
            Some(email),
            None,
            display_name,
            password_hash,
            session_hash,
            email_code,
            require_code,
            identity,
        )
        .await
    }

    /// Creates an Account (identified by email and/or username) from one
    /// Account invitation and consumes it atomically.
    #[allow(clippy::too_many_arguments)]
    pub async fn redeem_account_invitation_with_identifier(
        &self,
        token: &str,
        email: Option<&str>,
        username: Option<&str>,
        display_name: &str,
        password_hash: &str,
        session_hash: &[u8; 32],
        email_code: Option<&str>,
        require_code: bool,
        identity: Option<(&str, &str)>,
    ) -> Result<HostAccount, HostError> {
        let email = email.map(normalize_email).transpose()?;
        let username = username.map(normalize_username).transpose()?;
        if let Some(email) = email.as_deref() {
            Self::validate_signup(email, display_name)?;
        } else {
            Self::validate_local_signup(username.as_deref().unwrap_or_default(), display_name)?;
        }
        let display_name = display_name.trim();
        let token_hash = hash_token(token);
        // Only a present address can be verified: an email-less Account starts
        // unverified even when created through an identity provider.
        let email_verified_row = email.is_some() && (require_code || identity.is_some());
        let id = Id::new();
        let mut tx = self.begin_write().await?;
        let now = Timestamp::now().as_microseconds();
        let quota = {
            let mut exec = tx.exec();
            let mut quota_q = exec.sql();
            quota_q
                .push("SELECT quota FROM account_invitations WHERE token_hash = ")
                .bind(&token_hash)
                .push(" AND used_at IS NULL AND expires_at > ")
                .bind(now)
                .for_update();
            let quota = exec
                .fetch_opt_i64(quota_q)
                .await?
                .ok_or(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ))?;
            let quota = u32::try_from(quota)
                .map_err(|_| HostError::Invitation("the invitation quota is invalid"))?;
            if require_code {
                let Some(email) = email.as_deref() else {
                    return Err(HostError::Invalid(
                        "the email code is not valid or has expired".to_owned(),
                    ));
                };
                if !verify_code_tx(
                    &mut exec,
                    "invite",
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
            }
            if let Some(email) = &email {
                let mut existing = exec.sql();
                existing
                    .push("SELECT 1 FROM host_accounts WHERE email = ")
                    .bind(email);
                if exec.fetch_optional(existing).await?.is_some() {
                    return Err(HostError::EmailTaken);
                }
            }
            if let Some(username) = &username {
                let mut existing = exec.sql();
                existing
                    .push("SELECT 1 FROM host_accounts WHERE ")
                    .lower_username("username")
                    .push(" = ")
                    .bind(username);
                if exec.fetch_optional(existing).await?.is_some() {
                    return Err(HostError::UsernameTaken);
                }
            }
            let mut insert_account = exec.sql();
            insert_account
                .insert_unscoped("host_accounts")
                .col("id", id)
                .col("email", email.as_deref())
                .col("username", username.as_deref())
                .col("display_name", display_name)
                .col("password_hash", password_hash)
                .col("is_operator", 0_i64)
                .col("space_quota", i64::from(quota))
                .col_flag("email_verified", email_verified_row)
                .col("created_at", now)
                .finish();
            exec.execute(insert_account).await.map_err(|error| {
                if is_unique_violation(&error) {
                    if email.is_some() && username.is_none() {
                        HostError::EmailTaken
                    } else {
                        HostError::UsernameTaken
                    }
                } else {
                    error.into()
                }
            })?;
            link_registered_identity(&mut exec, id, identity, email.as_deref(), now).await?;
            let mut consume = exec.sql();
            consume
                .push("UPDATE account_invitations SET used_at = ")
                .bind(now)
                .push(", used_by = ")
                .bind(id)
                .push(" WHERE token_hash = ")
                .bind(&token_hash)
                .push(" AND used_at IS NULL AND expires_at > ")
                .bind(now);
            if exec.execute(consume).await? == 0 {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            let mut insert_session = exec.sql();
            insert_session
                .insert_unscoped("host_sessions")
                .col("id", Id::new())
                .col("token_hash", session_hash)
                .col("account_id", id)
                .col("kind", "invitation")
                .col("name", "Invitation")
                .col("created_at", now)
                .col("last_seen", now)
                .finish();
            exec.execute(insert_session).await?;
            quota
        };
        tx.commit().await?;
        Ok(HostAccount {
            id,
            email,
            username,
            email_verified: email_verified_row,
            display_name: display_name.to_owned(),
            is_operator: false,
            space_quota: quota,
            status: "active".to_owned(),
            created_at: now,
        })
    }

    /// Applies one invitation to an existing Account, consuming it only when
    /// the invitation raises the Account's quota.
    pub async fn accept_account_invitation(
        &self,
        token: &str,
        account_id: Id,
    ) -> Result<(HostAccount, bool), HostError> {
        let token_hash = hash_token(token);
        let mut tx = self.begin_write().await?;
        let now = Timestamp::now().as_microseconds();
        let answer = 'tx: {
            let mut exec = tx.exec();
            let mut quota_q = exec.sql();
            quota_q
                .push("SELECT quota FROM account_invitations WHERE token_hash = ")
                .bind(&token_hash)
                .push(" AND used_at IS NULL AND expires_at > ")
                .bind(now)
                .for_update();
            let quota = exec
                .fetch_opt_i64(quota_q)
                .await?
                .ok_or(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ))?;
            let quota = u32::try_from(quota)
                .map_err(|_| HostError::Invitation("the invitation quota is invalid"))?;
            let mut account_q = exec.sql();
            account_q
                .push(SELECT_ACCOUNTS)
                .push("WHERE id = ")
                .bind(account_id)
                .for_update();
            let row = exec
                .fetch_one(account_q)
                .await
                .map_err(|error| match error {
                    sqlx::Error::RowNotFound => {
                        HostError::Invitation("the Account is no longer available")
                    }
                    other => other.into(),
                })?;
            let mut account = account_from_row(&row)?;
            if account.space_quota >= quota {
                break 'tx (account, false);
            }
            let mut update = exec.sql();
            update
                .push("UPDATE host_accounts SET space_quota = ")
                .bind(i64::from(quota))
                .push(" WHERE id = ")
                .bind(account_id);
            exec.execute(update).await?;
            let mut consume = exec.sql();
            consume
                .push("UPDATE account_invitations SET used_at = ")
                .bind(now)
                .push(", used_by = ")
                .bind(account_id)
                .push(" WHERE token_hash = ")
                .bind(&token_hash)
                .push(" AND used_at IS NULL AND expires_at > ")
                .bind(now);
            if exec.execute(consume).await? == 0 {
                return Err(HostError::Invitation(
                    "the invitation is not valid or has expired",
                ));
            }
            account.space_quota = quota;
            (account, true)
        };
        tx.commit().await?;
        Ok(answer)
    }

    /// Replaces a password and clears every Session, Space credential, and
    /// handoff of the Account in one transaction.
    pub async fn recover_password_offline(
        &self,
        account: Id,
        password_hash: &str,
    ) -> Result<Option<OfflineRecovery>, HostError> {
        let mut tx = self.begin_write().await?;
        let recovery = 'tx: {
            let mut exec = tx.exec();
            let mut update = exec.sql();
            update
                .push("UPDATE host_accounts SET password_hash = ")
                .bind(password_hash)
                .push(" WHERE id = ")
                .bind(account);
            if exec.execute(update).await? == 0 {
                break 'tx None;
            }
            let (revoked, revoked_handoffs, _) =
                clear_offline_credentials_in(&mut exec, account, false).await?;
            Some(OfflineRecovery {
                account_id: account,
                removed_authenticator: false,
                revoked,
                revoked_handoffs,
            })
        };
        tx.commit().await?;
        if let Some(recovery) = &recovery {
            self.forget_touched_sessions(&recovery.revoked.sessions);
        }
        Ok(recovery)
    }

    /// Removes an Authenticator and clears every Session, Space credential,
    /// and handoff of the Account in one transaction.
    pub async fn recover_authenticator_offline(
        &self,
        account: Id,
    ) -> Result<Option<OfflineRecovery>, HostError> {
        let mut tx = self.begin_write().await?;
        let recovery = 'tx: {
            let mut exec = tx.exec();
            let mut exists = exec.sql();
            exists
                .push("SELECT id FROM host_accounts WHERE id = ")
                .bind(account);
            if exec.fetch_opt_str(exists).await?.is_none() {
                break 'tx None;
            }
            let (revoked, revoked_handoffs, removed_authenticator) =
                clear_offline_credentials_in(&mut exec, account, true).await?;
            Some(OfflineRecovery {
                account_id: account,
                removed_authenticator,
                revoked,
                revoked_handoffs,
            })
        };
        tx.commit().await?;
        if let Some(recovery) = &recovery {
            self.forget_touched_sessions(&recovery.revoked.sessions);
        }
        Ok(recovery)
    }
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
