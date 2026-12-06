//! Account creation, credentials, roles, and removal.

use crate::postgres::{space_query, space_query_as, space_query_scalar};

use argon2::Argon2;
use argon2::password_hash::{PasswordHasher, PasswordVerifier, phc::PasswordHash};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::role::Role;
use neha::time::Timestamp;
use serde_json::Value;
use sqlx::Row;

use super::session::{issue_session_in, liveness_cutoffs};
use super::{
    IdentityError, PostgresIdentity, SessionClient, caller_live, finish_transaction,
    lock_invariant, now, record_command_answer, recorded_identity_command,
};
use crate::passkey::PasskeyView;

#[cfg(test)]
use std::collections::HashMap;
#[cfg(test)]
use std::sync::{Arc, LazyLock, Mutex};
#[cfg(test)]
use tokio::sync::Notify;

#[cfg(test)]
#[derive(Clone)]
struct LoginPause {
    reached: Arc<Notify>,
    release: Arc<Notify>,
}

#[cfg(test)]
type LoginPauseKey = (Id, Id);
#[cfg(test)]
static LOGIN_PAUSE: LazyLock<Mutex<HashMap<LoginPauseKey, LoginPause>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
#[cfg(test)]
static PASSWORD_ROTATION_DONE: LazyLock<Mutex<HashMap<LoginPauseKey, Arc<Notify>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

/// The shortest password a Space accepts.
pub const MIN_PASSWORD_BYTES: usize = 8;

/// The longest display name a Space accepts.
pub const MAX_DISPLAY_NAME_CHARS: usize = 64;

/// How many passkeys one account may hold. A sign-in reads all of them, so
/// the list stays short enough to read in one request.
pub const MAX_PASSKEYS: usize = 10;

/// The longest passkey name a Space accepts, in Unicode scalar values.
pub const MAX_PASSKEY_NAME_CHARS: usize = 64;

/// A person who can sign in to the Space.
pub use crate::identity::sqlite::account::Account;

/// What an Authenticator start left behind.
pub use crate::identity::sqlite::account::AuthenticatorStarted;

/// What a confirm or a removal left behind.
pub use crate::identity::sqlite::account::AuthenticatorChange;

/// What a password sign-in reached.
pub use crate::identity::sqlite::account::Login;

impl PostgresIdentity {
    /// Returns whether the Space has any account.
    pub async fn has_accounts(&self) -> Result<bool, IdentityError> {
        let count: i64 = space_query_scalar(self.space_id, "SELECT COUNT(*) FROM accounts")
            .fetch_one(&self.pool)
            .await?;

        Ok(count > 0)
    }

    /// Creates the first account as the Space Owner and returns a device
    /// token.
    ///
    /// The insert only succeeds while the Space has no account, so two joins
    /// that race on the first invitation cannot both become the Owner.
    pub async fn create_owner(
        &self,
        display_name: &str,
        password: &str,
    ) -> Result<(Account, String), IdentityError> {
        self.create_owner_with(display_name, password, SessionClient::default())
            .await
    }

    /// Creates the Space's Owner and signs the client that joined in.
    pub async fn create_owner_with(
        &self,
        display_name: &str,
        password: &str,
        client: SessionClient,
    ) -> Result<(Account, String), IdentityError> {
        let display_name = validate_display_name(display_name)?;
        validate_password(password)?;
        let id = Id::new();
        let password_hash = hash_password(password)?;
        let created_at = Timestamp::now().as_microseconds();
        let (_permit, mut transaction) = self.begin_permitted().await?;
        lock_invariant(&mut transaction, &format!("neha:owner:{}", self.space_id)).await?;
        let inserted = space_query(
            self.space_id,
            "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at, role) \
             SELECT ?, ?, ?, 1, ?, 'owner' WHERE NOT EXISTS (SELECT 1 FROM accounts)",
        )
        .bind(id.to_string())
        .bind(&display_name)
        .bind(password_hash)
        .bind(created_at)
        .execute(&mut *transaction)
        .await;
        match inserted {
            Ok(inserted) if inserted.rows_affected() == 0 => {
                return Err(IdentityError::AlreadyInitialized);
            }
            Ok(_) => {}
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(IdentityError::NameTaken);
            }
            Err(error) => return Err(error.into()),
        }
        let account = Account {
            id,
            display_name,
            is_admin: true,
            role: Role::Owner,
        };
        let (token, _session) =
            issue_session_in(&mut transaction, self.space_id, account.id, client, None).await?;
        transaction.commit().await?;

        Ok((account, token))
    }

    /// Adds an account beyond the first one, as an invitation will; for the
    /// integration tests, through `test_support`.
    #[cfg(feature = "test-support")]
    pub(crate) async fn add_account_for_test(
        &self,
        display_name: &str,
        password: &str,
    ) -> Result<Account, IdentityError> {
        let display_name = validate_display_name(display_name)?;
        validate_password(password)?;
        self.insert_account(&display_name, password, Role::Member)
            .await
            .map(|(account, _)| account)
    }

    /// Creates the account an invitation admits, with the identifier the
    /// invitation's claim already names.
    pub async fn create_invited(
        &self,
        id: Id,
        display_name: &str,
        password: &str,
    ) -> Result<(Account, String), IdentityError> {
        self.create_invited_with(id, display_name, password, SessionClient::default())
            .await
    }

    /// Creates the account an invitation admits and signs the client in.
    pub async fn create_invited_with(
        &self,
        id: Id,
        display_name: &str,
        password: &str,
        client: SessionClient,
    ) -> Result<(Account, String), IdentityError> {
        let display_name = validate_display_name(display_name)?;
        validate_password(password)?;
        self.insert_account_with_id_and_role(id, &display_name, password, Role::Member)
            .await?;
        let (token, _session) = self.issue_session(id, client).await?;

        Ok((
            Account {
                id,
                display_name,
                is_admin: false,
                role: Role::Member,
            },
            token,
        ))
    }

    /// Inserts an account with a role and returns it with a device token.
    #[cfg(feature = "test-support")]
    async fn insert_account(
        &self,
        display_name: &str,
        password: &str,
        role: Role,
    ) -> Result<(Account, String), IdentityError> {
        self.insert_account_with_id(Id::new(), display_name, password, role)
            .await
    }

    /// Inserts an account with a given identifier and role.
    #[cfg(feature = "test-support")]
    async fn insert_account_with_id(
        &self,
        id: Id,
        display_name: &str,
        password: &str,
        role: Role,
    ) -> Result<(Account, String), IdentityError> {
        let account = self
            .insert_account_with_id_and_role(id, display_name, password, role)
            .await?;
        let (token, _session) = self
            .issue_session(account.id, SessionClient::default())
            .await?;

        Ok((account, token))
    }

    /// Inserts the account row alone.
    async fn insert_account_with_id_and_role(
        &self,
        id: Id,
        display_name: &str,
        password: &str,
        role: Role,
    ) -> Result<Account, IdentityError> {
        let password_hash = hash_password(password)?;
        let created_at = Timestamp::now().as_microseconds();
        // The unique index on the name compares without case, so a repeat in
        // any case is a unique violation.
        let inserted = self
            .execute_write(
                space_query(
                    self.space_id,
                    "INSERT INTO accounts \
                     (id, display_name, password_hash, is_admin, created_at, role) \
                     VALUES (?, ?, ?, ?, ?, ?)",
                )
                .bind(id.to_string())
                .bind(display_name)
                .bind(password_hash)
                .bind(i64::from(role.administers()))
                .bind(created_at)
                .bind(role.as_str()),
            )
            .await;
        match inserted {
            Ok(_) => {}
            Err(IdentityError::Database(sqlx::Error::Database(error)))
                if error.is_unique_violation() =>
            {
                return Err(IdentityError::NameTaken);
            }
            Err(error) => return Err(error),
        }

        Ok(Account {
            id,
            display_name: display_name.to_owned(),
            is_admin: role.administers(),
            role,
        })
    }

    /// Checks a password and returns a device token.
    pub async fn login(
        &self,
        display_name: &str,
        password: &str,
    ) -> Result<(Account, String), IdentityError> {
        match self
            .login_with(display_name, password, SessionClient::default())
            .await?
        {
            Login::Session { account, token } => Ok((account, token)),
            Login::CodeRequired { .. } => Err(IdentityError::CodeRequired),
        }
    }

    /// Checks a password and returns the account with the hash it was
    /// checked against.
    async fn verify_password(
        &self,
        display_name: &str,
        password: &str,
    ) -> Result<(Account, String), IdentityError> {
        // A User signs in with the name as it was typed: names differ only
        // in ASCII case nowhere in the Space, and the unique index over
        // `lower` keeps it so.
        let row = space_query(
            self.space_id,
            "SELECT id, display_name, is_admin, role, password_hash FROM accounts \
             WHERE lower(display_name) = lower(?)",
        )
        .bind(display_name)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Err(IdentityError::InvalidCredentials);
        };
        let stored: String = row.try_get("password_hash")?;
        let parsed = PasswordHash::new(&stored).map_err(|_| IdentityError::Corrupt)?;
        Argon2::default()
            .verify_password(password.as_bytes(), &parsed)
            .map_err(|_| IdentityError::InvalidCredentials)?;

        Ok((account_from_row(&row)?, stored))
    }

    /// Checks a password and signs a named client in, or holds the sign-in
    /// for an Authenticator code.
    ///
    /// Whether the account has a confirmed Authenticator is read under the
    /// same write lock as the session insert, so a seed confirmed while the
    /// password was checked earns no password-only session.
    pub async fn login_with(
        &self,
        display_name: &str,
        password: &str,
        client: SessionClient,
    ) -> Result<Login, IdentityError> {
        let (account, stored) = self.verify_password(display_name, password).await?;

        // The password hash was checked outside a transaction. A change that
        // committed while Argon2 was running must not let the old password
        // sign a new session in, so the insert re-reads the hash under the
        // write lock and fails when it moved.
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        #[cfg(test)]
        let login_pause_key = (self.space_id, account.id);
        let result = async {
            let current: String = space_query_scalar(
                self.space_id,
                "SELECT password_hash FROM accounts WHERE id = ? FOR UPDATE",
            )
            .bind(account.id.to_string())
            .fetch_one(&mut *transaction)
            .await?;
            if current != stored {
                return Err(IdentityError::InvalidCredentials);
            }
            #[cfg(test)]
            {
                let login_pause = LOGIN_PAUSE.lock().unwrap().get(&login_pause_key).cloned();
                if let Some(pause) = login_pause {
                    pause.reached.notify_one();
                    pause.release.notified().await;
                }
            }
            let authenticator: Option<(Vec<u8>, i64)> = space_query_as(
                self.space_id,
                "SELECT sealed, confirmed FROM authenticators WHERE account_id = ?",
            )
            .bind(account.id.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            if let Some((sealed, confirmed)) = authenticator
                && confirmed != 0
            {
                return Ok(Login::CodeRequired {
                    account,
                    password_hash: current,
                    sealed,
                });
            }
            let (token, _session) =
                issue_session_in(&mut transaction, self.space_id, account.id, client, None).await?;

            Ok(Login::Session { account, token })
        }
        .await;

        finish_transaction(transaction, result).await
    }

    /// Returns the Space's Owner, once the first User has joined.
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

    /// Returns every account identifier the Space holds.
    pub async fn account_ids(&self) -> Result<Vec<Id>, IdentityError> {
        let rows = space_query(self.space_id, "SELECT id FROM accounts")
            .fetch_all(&self.pool)
            .await?;

        rows.iter()
            .map(|row| -> Result<Id, IdentityError> {
                let id: String = row.try_get("id")?;
                id.parse().map_err(|_| IdentityError::Corrupt)
            })
            .collect()
    }

    /// Deletes an account and the tokens that sign it in.
    ///
    /// A join that ends between the account and the record leaves an account
    /// that never became a User; the start-up repair drops it here.
    pub async fn forget_account(&self, account: Id) -> Result<(), IdentityError> {
        // Reserve the write lock before reading, so another writer cannot make
        // this snapshot stale between a check and its write.
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        space_query(self.space_id, "DELETE FROM sessions WHERE account_id = ?")
            .bind(account.to_string())
            .execute(&mut *transaction)
            .await?;
        space_query(
            self.space_id,
            "DELETE FROM authenticators WHERE account_id = ?",
        )
        .bind(account.to_string())
        .execute(&mut *transaction)
        .await?;
        space_query(self.space_id, "DELETE FROM passkeys WHERE account_id = ?")
            .bind(account.to_string())
            .execute(&mut *transaction)
            .await?;
        space_query(
            self.space_id,
            "DELETE FROM account_identities WHERE account_id = ?",
        )
        .bind(account.to_string())
        .execute(&mut *transaction)
        .await?;
        space_query(self.space_id, "DELETE FROM accounts WHERE id = ?")
            .bind(account.to_string())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;

        Ok(())
    }

    /// Sets an account's role and keeps its legacy Admin flag in step.
    pub async fn set_role(&self, account: Id, role: Role) -> Result<bool, IdentityError> {
        let updated = self
            .execute_write(
                space_query(
                    self.space_id,
                    "UPDATE accounts SET role = ?, is_admin = ? \
                     WHERE id = ? AND (role <> ? OR is_admin <> ?)",
                )
                .bind(role.as_str())
                .bind(i64::from(role.administers()))
                .bind(account.to_string())
                .bind(role.as_str())
                .bind(i64::from(role.administers())),
            )
            .await?;

        Ok(updated.rows_affected() > 0)
    }

    /// Brings the stored roles in step with the record.
    ///
    /// The record decides a role; the account row is what authenticates a
    /// call. A start repairs a change that ended between the two writes.
    pub async fn sync_roles(&self, roles: &[(Id, Role)]) -> Result<usize, IdentityError> {
        let mut changed = 0;
        for (account, role) in roles {
            if self.set_role(*account, *role).await? {
                changed += 1;
            }
        }

        Ok(changed)
    }

    /// Changes the account's password for one command, ending its other
    /// sessions.
    ///
    /// The current session survives, so the client that changed the password
    /// stays signed in. The answer names the sessions whose clients a crash
    /// must tell, and it never carries a password or a hash.
    pub async fn change_password_for_command(
        &self,
        command: Id,
        fingerprint: &str,
        account: Id,
        current_session: Id,
        current_password: &str,
        new_password: &str,
    ) -> Result<Value, IdentityError> {
        validate_password(new_password)?;
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        #[cfg(test)]
        let rotation_pause_key = (self.space_id, account);
        let result = async {
            if let Some(answer) = recorded_identity_command(
                &mut transaction,
                self.space_id,
                command,
                fingerprint,
                account,
            )
            .await?
            {
                return Ok(answer);
            }
            if !caller_live(&mut transaction, self.space_id, account, current_session).await? {
                return Err(IdentityError::SessionEnded);
            }
            let stored: String = space_query_scalar(
                self.space_id,
                "SELECT password_hash FROM accounts WHERE id = ? FOR UPDATE",
            )
            .bind(account.to_string())
            .fetch_one(&mut *transaction)
            .await?;
            let parsed = PasswordHash::new(&stored).map_err(|_| IdentityError::Corrupt)?;
            Argon2::default()
                .verify_password(current_password.as_bytes(), &parsed)
                .map_err(|_| IdentityError::WrongPassword)?;
            let password_hash = hash_password(new_password)?;
            space_query(
                self.space_id,
                "UPDATE accounts SET password_hash = ? WHERE id = ?",
            )
            .bind(password_hash)
            .bind(account.to_string())
            .execute(&mut *transaction)
            .await?;
            let rows = space_query(
                self.space_id,
                "SELECT id FROM sessions WHERE account_id = ? AND id != ?",
            )
            .bind(account.to_string())
            .bind(current_session.to_string())
            .fetch_all(&mut *transaction)
            .await?;
            let mut revoked = Vec::with_capacity(rows.len());
            for row in &rows {
                let id: String = row.try_get("id")?;
                revoked.push(id);
            }
            space_query(
                self.space_id,
                "DELETE FROM sessions WHERE account_id = ? AND id != ?",
            )
            .bind(account.to_string())
            .bind(current_session.to_string())
            .execute(&mut *transaction)
            .await?;
            let answer = serde_json::json!({
                "user": account.to_string(),
                "changed": true,
                "revoked": revoked,
            });
            record_command_answer(
                &mut transaction,
                self.space_id,
                command,
                fingerprint,
                &answer,
            )
            .await?;

            Ok(answer)
        }
        .await;

        let answer = finish_transaction(transaction, result).await;
        #[cfg(test)]
        if answer.is_ok()
            && let Some(done) = PASSWORD_ROTATION_DONE
                .lock()
                .unwrap()
                .get(&rotation_pause_key)
                .cloned()
        {
            done.notify_one();
        }
        answer
    }

    /// Stores a new, unconfirmed Authenticator seed for an account, sealed,
    /// for one command.
    ///
    /// A seed that waited for a confirmation is replaced, so a User who lost
    /// the QR code starts again without a second row. The command's answer
    /// records the start and never the seed, so a retry answers from the
    /// record and rotates nothing.
    pub async fn set_authenticator_for_command(
        &self,
        command: Id,
        fingerprint: &str,
        account: Id,
        sealed: &[u8],
    ) -> Result<AuthenticatorStarted, IdentityError> {
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            if let Some(answer) = recorded_identity_command(
                &mut transaction,
                self.space_id,
                command,
                fingerprint,
                account,
            )
            .await?
            {
                return Ok(AuthenticatorStarted::Recorded { answer });
            }
            let stored = space_query(
                self.space_id,
                "INSERT INTO authenticators (account_id, sealed, confirmed, last_step, created_at) \
                 VALUES (?, ?, 0, -1, ?) \
                 ON CONFLICT(space_id, account_id) DO UPDATE SET sealed = excluded.sealed, \
                 confirmed = 0, last_step = -1, created_at = excluded.created_at \
                 WHERE authenticators.confirmed = 0",
            )
            .bind(account.to_string())
            .bind(sealed)
            .bind(now())
            .execute(&mut *transaction)
            .await?
            .rows_affected();
            // A confirmed seed gives way only to a removal with a code, so a
            // session alone cannot replace a User's Authenticator.
            if stored != 1 {
                return Ok(AuthenticatorStarted::Kept);
            }
            let answer = serde_json::json!({ "user": account.to_string(), "started": true });
            record_command_answer(
                &mut transaction,
                self.space_id,
                command,
                fingerprint,
                &answer,
            )
            .await?;

            Ok(AuthenticatorStarted::Made)
        }
        .await;

        finish_transaction(transaction, result).await
    }

    /// Returns the account a display name belongs to, compared without case.
    pub async fn account_by_name(
        &self,
        display_name: &str,
    ) -> Result<Option<Account>, IdentityError> {
        let row = space_query(
            self.space_id,
            "SELECT id, display_name, is_admin, role, password_hash FROM accounts \
             WHERE lower(display_name) = lower(?)",
        )
        .bind(display_name)
        .fetch_optional(&self.pool)
        .await?;

        row.as_ref().map(account_from_row).transpose()
    }

    /// Stores a passkey against the account that registered it, for the
    /// session that authorized it, and answers when it was added.
    ///
    /// The insert is one statement, so a session revoked after the request
    /// was authorized adds nothing, an account at its limit adds nothing, and
    /// the answer is the timestamp the row holds. The credential identifier is
    /// the table's key, so one authenticator cannot register the same key
    /// twice.
    pub async fn add_passkey(
        &self,
        account: Id,
        session: Id,
        credential_id: &[u8],
        passkey: &str,
        name: Option<&str>,
    ) -> Result<i64, IdentityError> {
        let name = normalize_passkey_name(name)?;
        // One guarded writer decides every condition and the answer: the
        // session's liveness, the account's room, the row, and the timestamp
        // it reports. The cutoffs are sampled after the lock, so a session
        // that crosses its lifetime during the wait is refused.
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let now = Timestamp::now().as_microseconds();
        let (idle, aged) = liveness_cutoffs(now);
        let inserted = space_query_scalar::<i64>(
            self.space_id,
            "INSERT INTO passkeys (credential_id, account_id, passkey, created_at, name) \
             SELECT ?, ?, ?, ?, ? \
             WHERE EXISTS (SELECT 1 FROM sessions \
                           WHERE id = ? AND account_id = ? \
                             AND last_seen > ? AND created_at > ?) \
               AND (SELECT COUNT(*) FROM passkeys WHERE account_id = ?) < ? \
             RETURNING created_at",
        )
        .bind(credential_id)
        .bind(account.to_string())
        .bind(passkey)
        .bind(now)
        .bind(name)
        .bind(session.to_string())
        .bind(account.to_string())
        .bind(idle)
        .bind(aged)
        .bind(account.to_string())
        .bind(i64::try_from(MAX_PASSKEYS).unwrap_or(i64::MAX))
        .fetch_optional(&mut *transaction)
        .await;
        let answer = match inserted {
            Ok(Some(created_at)) => Ok(created_at),
            // The row was refused: the same snapshot says whether the session
            // or the account's room was missing.
            Ok(None) => {
                let (live, held): (i64, i64) = space_query_as(
                    self.space_id,
                    "SELECT \
                       (SELECT COUNT(*) FROM sessions \
                        WHERE id = ? AND account_id = ? \
                          AND last_seen > ? AND created_at > ?), \
                       (SELECT COUNT(*) FROM passkeys WHERE account_id = ?)",
                )
                .bind(session.to_string())
                .bind(account.to_string())
                .bind(idle)
                .bind(aged)
                .bind(account.to_string())
                .fetch_one(&mut *transaction)
                .await?;
                if live == 0 {
                    Err(IdentityError::SessionEnded)
                } else if held >= i64::try_from(MAX_PASSKEYS).unwrap_or(i64::MAX) {
                    Err(IdentityError::PasskeyLimit)
                } else {
                    Err(IdentityError::Corrupt)
                }
            }
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                Err(IdentityError::PasskeyTaken)
            }
            Err(error) => Err(error.into()),
        };
        let created_at = answer?;
        transaction.commit().await?;

        Ok(created_at)
    }

    /// Signs the account in for a passed assertion, keeping the credential
    /// the assertion moved in the same transaction.
    ///
    /// The record is read inside the transaction, so a credential removed
    /// while the ceremony ran admits nothing, and `update` sees the state the
    /// other sign-ins left, so a counter never goes backwards. `update`
    /// answers the state to store, or `None` when the credential did not
    /// move.
    pub async fn finish_passkey_sign_in(
        &self,
        account: Id,
        credential_id: &[u8],
        client: SessionClient,
        update: impl FnOnce(&str) -> Result<Option<String>, IdentityError> + Send,
    ) -> Result<String, IdentityError> {
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            let stored: Option<String> = space_query_scalar(
                self.space_id,
                "SELECT passkey FROM passkeys WHERE credential_id = ? AND account_id = ?",
            )
            .bind(credential_id)
            .bind(account.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            let Some(stored) = stored else {
                return Err(IdentityError::PasskeyMissing);
            };
            if let Some(state) = update(&stored)? {
                let moved = space_query(
                    self.space_id,
                    "UPDATE passkeys SET passkey = ? \
                     WHERE credential_id = ? AND account_id = ?",
                )
                .bind(state)
                .bind(credential_id)
                .bind(account.to_string())
                .execute(&mut *transaction)
                .await?
                .rows_affected();
                if moved != 1 {
                    return Err(IdentityError::PasskeyMissing);
                }
            }
            let (token, _session) = issue_session_in(
                &mut transaction,
                self.space_id,
                account,
                client,
                Some(credential_id),
            )
            .await?;

            Ok(token)
        }
        .await;
        let token = result?;
        transaction.commit().await?;

        Ok(token)
    }

    /// Returns the account's passkeys, newest first.
    pub async fn passkeys(
        &self,
        account: Id,
    ) -> Result<Vec<(Vec<u8>, String, i64)>, IdentityError> {
        let rows = space_query(
            self.space_id,
            "SELECT credential_id, passkey, created_at FROM passkeys \
             WHERE account_id = ? ORDER BY created_at DESC, credential_id ASC",
        )
        .bind(account.to_string())
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|row| Ok((row.try_get(0)?, row.try_get(1)?, row.try_get(2)?)))
            .collect()
    }

    /// Returns the account's passkeys with their live-session counts, newest
    /// first. The current session is named separately so a password session
    /// marks no credential current.
    pub async fn passkey_views(
        &self,
        account: Id,
        current_session: Id,
    ) -> Result<Vec<PasskeyView>, IdentityError> {
        self.passkey_views_at(account, current_session, now()).await
    }

    pub(super) async fn passkey_views_at(
        &self,
        account: Id,
        current_session: Id,
        now: i64,
    ) -> Result<Vec<PasskeyView>, IdentityError> {
        let (idle, aged) = liveness_cutoffs(now);
        let rows = space_query(
            self.space_id,
            "SELECT p.credential_id, p.name, p.created_at, \
                    EXISTS (SELECT 1 FROM sessions s \
                            WHERE s.id = ? AND s.account_id = p.account_id \
                              AND s.passkey_id = p.credential_id \
                              AND s.last_seen > ? AND s.created_at > ?) AS current_session, \
                    (SELECT COUNT(*) FROM sessions s \
                     WHERE s.account_id = p.account_id \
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
                let session_count: i64 = row.try_get("session_count")?;
                Ok(PasskeyView {
                    id: URL_SAFE_NO_PAD.encode(credential_id),
                    created_at: row.try_get("created_at")?,
                    name: row.try_get("name")?,
                    current_session: row.try_get("current_session")?,
                    session_count: u32::try_from(session_count)
                        .map_err(|_| IdentityError::Corrupt)?,
                })
            })
            .collect()
    }

    /// Names one of the caller's passkeys, or answers false when the
    /// credential is absent or belongs to another account. An empty name
    /// clears it. The caller's liveness and the scoped update share one write
    /// transaction, so a session that ended while the request waited changes
    /// nothing.
    pub async fn rename_passkey(
        &self,
        account: Id,
        session: Id,
        credential_id: &[u8],
        name: Option<&str>,
    ) -> Result<bool, IdentityError> {
        let name = normalize_passkey_name(name)?;
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            let now = now();
            let (idle, aged) = liveness_cutoffs(now);
            let live: Option<i64> = space_query_scalar(
                self.space_id,
                "SELECT 1 FROM sessions \
                 WHERE id = ? AND account_id = ? \
                   AND last_seen > ? AND created_at > ?",
            )
            .bind(session.to_string())
            .bind(account.to_string())
            .bind(idle)
            .bind(aged)
            .fetch_optional(&mut *transaction)
            .await?;
            if live.is_none() {
                return Err(IdentityError::SessionEnded);
            }
            let renamed = space_query(
                self.space_id,
                "UPDATE passkeys SET name = ? \
                 WHERE credential_id = ? AND account_id = ?",
            )
            .bind(name)
            .bind(credential_id)
            .bind(account.to_string())
            .execute(&mut *transaction)
            .await?
            .rows_affected();

            Ok(renamed == 1)
        }
        .await;

        finish_transaction(transaction, result).await
    }

    /// Removes one of the account's passkeys and ends the sessions it signed
    /// in, answering those sessions, or `None` when the credential was gone.
    ///
    /// The credential and its sessions leave together, so a lost authenticator
    /// stops acting at once instead of holding the sessions it made.
    pub async fn remove_passkey(
        &self,
        account: Id,
        credential_id: &[u8],
    ) -> Result<Option<Vec<Id>>, IdentityError> {
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let removed = space_query(
            self.space_id,
            "DELETE FROM passkeys WHERE credential_id = ? AND account_id = ?",
        )
        .bind(credential_id)
        .bind(account.to_string())
        .execute(&mut *transaction)
        .await?
        .rows_affected();
        let ended = if removed == 1 {
            space_query_scalar::<String>(
                self.space_id,
                "DELETE FROM sessions \
                 WHERE account_id = ? AND passkey_id = ? \
                 RETURNING id",
            )
            .bind(account.to_string())
            .bind(credential_id)
            .fetch_all(&mut *transaction)
            .await?
            .into_iter()
            .map(|id| id.parse().map_err(|_| IdentityError::Corrupt))
            .collect::<Result<Vec<Id>, IdentityError>>()?
        } else {
            Vec::new()
        };
        transaction.commit().await?;

        Ok((removed == 1).then_some(ended))
    }

    /// Returns the account a credential belongs to, if the Space holds it.
    pub async fn passkey_owner(&self, credential_id: &[u8]) -> Result<Option<Id>, IdentityError> {
        let owner: Option<String> = space_query_scalar(
            self.space_id,
            "SELECT account_id FROM passkeys WHERE credential_id = ?",
        )
        .bind(credential_id)
        .fetch_optional(&self.pool)
        .await?;

        owner
            .map(|owner| owner.parse().map_err(|_| IdentityError::Corrupt))
            .transpose()
    }

    /// Returns the account's sealed seed and whether the User confirmed it.
    pub async fn authenticator(
        &self,
        account: Id,
    ) -> Result<Option<(Vec<u8>, bool)>, IdentityError> {
        let row = space_query(
            self.space_id,
            "SELECT sealed, confirmed FROM authenticators WHERE account_id = ?",
        )
        .bind(account.to_string())
        .fetch_optional(&self.pool)
        .await?;
        row.map(|row| {
            let confirmed: i64 = row.try_get("confirmed")?;
            Ok((row.try_get("sealed")?, confirmed != 0))
        })
        .transpose()
    }

    /// Marks the account's waiting seed confirmed for one command, when that
    /// very seed waits, and consumes the code's time step.
    ///
    /// The sealed bytes are compared, so a seed that replaced the one the
    /// code was checked against is never confirmed by it. The step is
    /// consumed in the same transaction, so the code confirms once.
    pub async fn confirm_authenticator_for_command(
        &self,
        command: Id,
        fingerprint: &str,
        account: Id,
        sealed: &[u8],
        step: u64,
    ) -> Result<AuthenticatorChange, IdentityError> {
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            if let Some(answer) = recorded_identity_command(
                &mut transaction,
                self.space_id,
                command,
                fingerprint,
                account,
            )
            .await?
            {
                return Ok(AuthenticatorChange::Recorded { answer });
            }
            let confirmed = space_query(
                self.space_id,
                "UPDATE authenticators SET confirmed = 1, last_step = ? \
                 WHERE account_id = ? AND confirmed = 0 AND sealed = ? AND last_step < ?",
            )
            .bind(i64::try_from(step).unwrap_or(i64::MAX))
            .bind(account.to_string())
            .bind(sealed)
            .bind(i64::try_from(step).unwrap_or(i64::MAX))
            .execute(&mut *transaction)
            .await?
            .rows_affected();
            if confirmed != 1 {
                return Ok(AuthenticatorChange::Absent);
            }
            let answer = serde_json::json!({
                "user": account.to_string(),
                "enabled": true,
            });
            record_command_answer(
                &mut transaction,
                self.space_id,
                command,
                fingerprint,
                &answer,
            )
            .await?;

            Ok(AuthenticatorChange::Changed { answer })
        }
        .await;

        finish_transaction(transaction, result).await
    }

    /// Forgets an account's seed for one command.
    ///
    /// A removal names the sealed bytes its code was checked against and
    /// consumes the code's step; a reset names neither. The answer records
    /// the caller and the User it concerns, so a retry after a crash answers
    /// from the record and never removes a seed added since.
    pub async fn remove_authenticator_for_command(
        &self,
        command: Id,
        fingerprint: &str,
        caller: Id,
        user: Id,
        sealed: Option<&[u8]>,
        step: Option<u64>,
    ) -> Result<AuthenticatorChange, IdentityError> {
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            if let Some(answer) = recorded_identity_command(
                &mut transaction,
                self.space_id,
                command,
                fingerprint,
                caller,
            )
            .await?
            {
                return Ok(AuthenticatorChange::Recorded { answer });
            }
            let step = step.map(|step| i64::try_from(step).unwrap_or(i64::MAX));
            let removed = space_query(
                self.space_id,
                "DELETE FROM authenticators \
                 WHERE account_id = ? AND (? IS NULL OR (sealed = ? AND last_step < ?))",
            )
            .bind(user.to_string())
            .bind(sealed)
            .bind(sealed)
            .bind(step)
            .execute(&mut *transaction)
            .await?
            .rows_affected();
            // A reset of a User who has no seed is the same outcome as one who
            // did, so it records the same answer and a retry replays it.
            if removed != 1 && sealed.is_some() {
                return Ok(AuthenticatorChange::Absent);
            }
            let answer = serde_json::json!({
                "user": caller.to_string(),
                "target": user.to_string(),
                "enabled": false,
            });
            record_command_answer(
                &mut transaction,
                self.space_id,
                command,
                fingerprint,
                &answer,
            )
            .await?;

            Ok(AuthenticatorChange::Changed { answer })
        }
        .await;

        finish_transaction(transaction, result).await
    }

    /// Returns every account with a confirmed Authenticator.
    pub async fn confirmed_authenticators(
        &self,
    ) -> Result<std::collections::HashSet<Id>, IdentityError> {
        let rows = space_query_scalar::<String>(
            self.space_id,
            "SELECT account_id FROM authenticators WHERE confirmed = 1",
        )
        .fetch_all(&self.pool)
        .await?;
        rows.iter()
            .map(|id| id.parse().map_err(|_| IdentityError::Corrupt))
            .collect()
    }

    /// Completes a sign-in whose code checked out against `sealed`: the
    /// password must still hash to the challenge's hash, that seed must
    /// still be the confirmed one, the step must be unconsumed, and the
    /// session is inserted under the same write lock.
    pub async fn finish_sign_in(
        &self,
        account: Id,
        client: SessionClient,
        password_hash: &str,
        sealed: &[u8],
        step: u64,
    ) -> Result<String, IdentityError> {
        let step = i64::try_from(step).unwrap_or(i64::MAX);
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            let current: String = space_query_scalar(
                self.space_id,
                "SELECT password_hash FROM accounts WHERE id = ? FOR UPDATE",
            )
            .bind(account.to_string())
            .fetch_one(&mut *transaction)
            .await?;
            if current != password_hash {
                return Err(IdentityError::SignInChanged);
            }
            let seed: Option<(Vec<u8>, i64)> = space_query_as(
                self.space_id,
                "SELECT sealed, confirmed FROM authenticators WHERE account_id = ?",
            )
            .bind(account.to_string())
            .fetch_optional(&mut *transaction)
            .await?;
            let Some((stored, confirmed)) = seed else {
                return Err(IdentityError::SignInChanged);
            };
            if confirmed == 0 || stored != sealed {
                return Err(IdentityError::SignInChanged);
            }
            let consumed = space_query(
                self.space_id,
                "UPDATE authenticators SET last_step = ? \
                 WHERE account_id = ? AND last_step < ?",
            )
            .bind(step)
            .bind(account.to_string())
            .bind(step)
            .execute(&mut *transaction)
            .await?
            .rows_affected();
            if consumed != 1 {
                return Err(IdentityError::CodeUsed);
            }
            let (token, _session) =
                issue_session_in(&mut transaction, self.space_id, account, client, None).await?;

            Ok(token)
        }
        .await;

        finish_transaction(transaction, result).await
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

pub(super) fn validate_display_name(display_name: &str) -> Result<String, IdentityError> {
    let trimmed = display_name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_DISPLAY_NAME_CHARS {
        return Err(IdentityError::InvalidName);
    }

    Ok(trimmed.to_owned())
}

/// Trims an optional passkey name and rejects text a credential list cannot
/// show unambiguously. An absent or blank name is the same unnamed credential.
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

pub(crate) fn validate_password(password: &str) -> Result<(), IdentityError> {
    if password.len() < MIN_PASSWORD_BYTES {
        return Err(IdentityError::WeakPassword);
    }

    Ok(())
}

pub(crate) fn hash_password(password: &str) -> Result<String, IdentityError> {
    let hash = Argon2::default()
        .hash_password(password.as_bytes())?
        .to_string();

    Ok(hash)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::identity::IdentityError;
    use crate::postgres::test_pool;
    use futures_util::FutureExt as _;

    #[tokio::test]
    async fn password_rotation_orders_against_session_issuance() {
        let Ok(url) = std::env::var("NEHA_TEST_DATABASE_URL") else {
            eprintln!(
                "skipping PostgreSQL credential race test: NEHA_TEST_DATABASE_URL is not set"
            );
            return;
        };
        let (pool, _schema) = test_pool(&url).await.unwrap();
        let space = Id::new();
        let store = crate::store::postgres::PostgresStore::open((*pool).clone(), space)
            .await
            .unwrap();
        let identity = Arc::new(
            PostgresIdentity::open_postgres_fenced((*pool).clone(), space, store.space_lease())
                .await
                .unwrap(),
        );
        let (account, owner_token) = identity
            .create_owner("Owner", "correct horse battery staple")
            .await
            .unwrap();
        let current_session = identity
            .authenticate_session(&owner_token)
            .await
            .unwrap()
            .unwrap()
            .session
            .id;
        let pause = LoginPause {
            reached: Arc::new(Notify::new()),
            release: Arc::new(Notify::new()),
        };
        LOGIN_PAUSE.lock().unwrap().insert(
            (space, account.id),
            LoginPause {
                reached: Arc::clone(&pause.reached),
                release: Arc::clone(&pause.release),
            },
        );
        let rotation_done = Arc::new(Notify::new());
        PASSWORD_ROTATION_DONE
            .lock()
            .unwrap()
            .insert((space, account.id), Arc::clone(&rotation_done));

        let login_identity = Arc::clone(&identity);
        let login = tokio::spawn(async move {
            login_identity
                .login_with(
                    "Owner",
                    "correct horse battery staple",
                    SessionClient::new("browser", "Web"),
                )
                .await
        });
        pause.reached.notified().await;
        let rotation_identity = Arc::clone(&identity);
        let rotation = tokio::spawn(async move {
            rotation_identity
                .change_password_for_command(
                    Id::new(),
                    "password:rotate",
                    account.id,
                    current_session,
                    "correct horse battery staple",
                    "a replacement passphrase",
                )
                .await
        });
        let observer_pool = (*pool).clone();
        for _ in 0..10_000 {
            if rotation_done.notified().now_or_never().is_some() {
                break;
            }
            let blocked: bool = sqlx::query_scalar(
                "SELECT EXISTS(SELECT 1 FROM pg_stat_activity \
                 WHERE wait_event_type = 'Lock' \
                   AND query LIKE '%SELECT password_hash FROM accounts%')",
            )
            .fetch_one(&observer_pool)
            .await
            .unwrap();
            if blocked {
                break;
            }
            tokio::task::yield_now().await;
        }
        pause.release.notify_one();
        let (login, rotation) = tokio::join!(login, rotation);
        let login = login.unwrap();
        let rotation = rotation.unwrap();
        LOGIN_PAUSE.lock().unwrap().remove(&(space, account.id));
        PASSWORD_ROTATION_DONE
            .lock()
            .unwrap()
            .remove(&(space, account.id));
        rotation.unwrap();
        if let Ok(Login::Session { token, .. }) = login {
            assert!(
                identity
                    .authenticate_session(&token)
                    .await
                    .unwrap()
                    .is_none(),
                "a login ordered before rotation must have its session revoked"
            );
        } else {
            assert!(matches!(login, Err(IdentityError::InvalidCredentials)));
        }
    }
}
