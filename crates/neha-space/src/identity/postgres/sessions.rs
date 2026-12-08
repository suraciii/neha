//! Session creation, authentication, and revocation.

use crate::postgres::{space_query, space_query_scalar};

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::time::Timestamp;
use rand::Rng as _;
use serde_json::Value;
use sqlx::Row;

use super::{
    Account, IdentityError, PostgresIdentity, account_from_row, caller_live, digest,
    finish_transaction, record_command_answer, recorded_identity_command,
};

/// What signed a session in: a browser, the CLI, or a client that did not say.
pub use crate::identity::sqlite::sessions::SessionClient;

/// One signed-in client of a User.
pub use crate::identity::sqlite::sessions::Session;

/// A token's account and the session it belongs to.
pub use crate::identity::sqlite::sessions::Authenticated;

impl PostgresIdentity {
    /// Returns the account a device token belongs to.
    pub async fn authenticate(&self, token: &str) -> Result<Option<Account>, IdentityError> {
        Ok(self
            .authenticate_session(token)
            .await?
            .map(|authenticated| authenticated.account))
    }

    /// Returns the account and session a token belongs to, and marks the
    /// session seen.
    pub async fn authenticate_session(
        &self,
        token: &str,
    ) -> Result<Option<Authenticated>, IdentityError> {
        let digest = digest(token);
        let now = Timestamp::now().as_microseconds();
        let (idle, aged) = liveness_cutoffs(now);
        // The read states whether the session is live, so an unknown token
        // costs a read and never a write.
        let row = space_query(
            self.space_id,
            "SELECT a.id, a.display_name, a.is_admin, a.role, \
                    s.id AS session_id, s.kind, s.name, \
                    s.created_at AS session_created_at, \
                    s.last_seen AS session_last_seen, \
                    (s.last_seen > ? AND s.created_at > ?) AS live \
             FROM sessions s JOIN accounts a ON a.id = s.account_id \
             WHERE s.token_hash = ?",
        )
        .bind(idle)
        .bind(aged)
        .bind(digest.as_slice())
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let live: bool = row.try_get("live")?;
        if !live {
            // The row goes only while it is still expired, so a request that
            // refreshed it meanwhile keeps it.
            self.execute_write(
                space_query(
                    self.space_id,
                    "DELETE FROM sessions \
                     WHERE token_hash = ? AND (last_seen <= ? OR created_at <= ?)",
                )
                .bind(digest.as_slice())
                .bind(idle)
                .bind(aged),
            )
            .await?;

            return Ok(None);
        }
        let account = account_from_row(&row)?;
        let session = session_from_row(&row)?;

        // A write on every request would make the database a bottleneck; one a
        // minute keeps a session's last activity honest enough.
        self.touch_session(session.id, now).await?;

        Ok(Some(Authenticated { account, session }))
    }

    /// Returns the ids of every live session, without marking any seen.
    pub async fn live_session_ids(&self) -> Result<std::collections::HashSet<Id>, IdentityError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let rows = space_query_scalar::<String>(
            self.space_id,
            "SELECT id FROM sessions WHERE sessions.last_seen > ? AND sessions.created_at > ?",
        )
        .bind(idle)
        .bind(aged)
        .fetch_all(&self.pool)
        .await?;
        let mut ids = std::collections::HashSet::with_capacity(rows.len());
        for id in rows {
            ids.insert(id.parse().map_err(|_| IdentityError::Corrupt)?);
        }

        Ok(ids)
    }

    /// Returns whether one session exists, without marking it seen.
    ///
    /// A server-initiated read (a push dispatch) must not look like activity
    /// from the browser the session belongs to.
    pub async fn session_exists(&self, account: Id, session: Id) -> Result<bool, IdentityError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let live: Option<i64> = space_query_scalar(self.space_id,
            "SELECT 1 FROM sessions \
             WHERE id = ? AND account_id = ? AND sessions.last_seen > ? AND sessions.created_at > ?",
        )
        .bind(session.to_string())
        .bind(account.to_string())
        .bind(idle)
        .bind(aged)
        .fetch_optional(&self.pool)
        .await?;

        Ok(live.is_some())
    }

    /// Returns whether one session still signs the account in, and marks it
    /// seen.
    ///
    /// A socket asks before each command and on each heartbeat, so a removal
    /// whose broadcast a crash lost cannot leave a removed session acting, and
    /// a long-lived socket does not look idle.
    pub async fn session_is_live(&self, account: Id, session: Id) -> Result<bool, IdentityError> {
        let now = Timestamp::now().as_microseconds();
        let (idle, aged) = liveness_cutoffs(now);
        let live: Option<i64> = space_query_scalar(self.space_id,
            "SELECT 1 FROM sessions \
             WHERE id = ? AND account_id = ? AND sessions.last_seen > ? AND sessions.created_at > ?",
        )
        .bind(session.to_string())
        .bind(account.to_string())
        .bind(idle)
        .bind(aged)
        .fetch_optional(&self.pool)
        .await?;
        if live.is_none() {
            // A socket whose session ran out of time learns it before acting,
            // and the dead row goes with the answer.
            self.execute_write(
                space_query(
                    self.space_id,
                    "DELETE FROM sessions \
                     WHERE id = ? AND account_id = ? \
                       AND (last_seen <= ? OR created_at <= ?)",
                )
                .bind(session.to_string())
                .bind(account.to_string())
                .bind(idle)
                .bind(aged),
            )
            .await?;

            return Ok(false);
        }

        self.touch_session(session, now).await?;

        Ok(true)
    }

    /// Returns the sessions signed in as one account, newest first.
    pub async fn sessions(&self, account: Id) -> Result<Vec<Session>, IdentityError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let rows = space_query(
            self.space_id,
            "SELECT id AS session_id, kind, name, \
                    created_at AS session_created_at, \
                    last_seen AS session_last_seen \
             FROM sessions WHERE account_id = ? \
               AND sessions.last_seen > ? AND sessions.created_at > ? \
             ORDER BY created_at DESC, id ASC",
        )
        .bind(account.to_string())
        .bind(idle)
        .bind(aged)
        .fetch_all(&self.pool)
        .await?;

        rows.iter().map(session_from_row).collect()
    }

    /// Ends one of the account's sessions, as a sign-out does.
    pub async fn end_session(&self, account: Id, session: Id) -> Result<bool, IdentityError> {
        let removed = self
            .execute_write(
                space_query(
                    self.space_id,
                    "DELETE FROM sessions WHERE id = ? AND account_id = ?",
                )
                .bind(session.to_string())
                .bind(account.to_string()),
            )
            .await?;

        Ok(removed.rows_affected() > 0)
    }

    /// Ends every session of the account, as signing out everywhere does.
    ///
    /// The caller is checked in the same transaction, so a logout authenticated
    /// before another command ended that session cannot delete the surviving
    /// sessions of the account.
    pub async fn end_all_sessions(
        &self,
        account: Id,
        caller: Id,
    ) -> Result<Vec<Id>, IdentityError> {
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            if !caller_live(&mut transaction, self.space_id, account, caller).await? {
                return Err(IdentityError::SessionEnded);
            }
            let rows = space_query(
                self.space_id,
                "SELECT id FROM sessions WHERE account_id = ?",
            )
            .bind(account.to_string())
            .fetch_all(&mut *transaction)
            .await?;
            let mut revoked = Vec::with_capacity(rows.len());
            for row in &rows {
                let id: String = row.try_get("id")?;
                revoked.push(id.parse().map_err(|_| IdentityError::Corrupt)?);
            }
            space_query(self.space_id, "DELETE FROM sessions WHERE account_id = ?")
                .bind(account.to_string())
                .execute(&mut *transaction)
                .await?;

            Ok(revoked)
        }
        .await;

        finish_transaction(transaction, result).await
    }

    /// Revokes one of the account's sessions for one command.
    ///
    /// The command records the answer in the same transaction as the removal,
    /// so a retry after a lost answer neither fails nor revokes another
    /// session, and a session of another account is never touched.
    pub async fn revoke_session_for_command(
        &self,
        command: Id,
        fingerprint: &str,
        account: Id,
        caller: Id,
        session: Id,
    ) -> Result<Value, IdentityError> {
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
                return Ok(answer);
            }
            if !caller_live(&mut transaction, self.space_id, account, caller).await? {
                return Err(IdentityError::SessionEnded);
            }
            let removed = space_query(
                self.space_id,
                "DELETE FROM sessions WHERE id = ? AND account_id = ?",
            )
            .bind(session.to_string())
            .bind(account.to_string())
            .execute(&mut *transaction)
            .await?;
            if removed.rows_affected() == 0 {
                return Err(IdentityError::SessionNotFound);
            }
            let answer = serde_json::json!({
                "user": account.to_string(),
                "session": session.to_string(),
                "revoked": true,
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

        finish_transaction(transaction, result).await
    }

    /// Revokes every session of the account for one command.
    ///
    /// The answer names every session it ended, so a retry can tell the
    /// clients a crash left signed in what happened.
    pub async fn revoke_all_sessions_for_command(
        &self,
        command: Id,
        fingerprint: &str,
        account: Id,
        caller: Id,
    ) -> Result<Value, IdentityError> {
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
                return Ok(answer);
            }
            if !caller_live(&mut transaction, self.space_id, account, caller).await? {
                return Err(IdentityError::SessionEnded);
            }
            let rows = space_query(
                self.space_id,
                "SELECT id FROM sessions WHERE account_id = ?",
            )
            .bind(account.to_string())
            .fetch_all(&mut *transaction)
            .await?;
            let mut revoked = Vec::with_capacity(rows.len());
            for row in &rows {
                let id: String = row.try_get("id")?;
                revoked.push(id);
            }
            space_query(self.space_id, "DELETE FROM sessions WHERE account_id = ?")
                .bind(account.to_string())
                .execute(&mut *transaction)
                .await?;
            let answer = serde_json::json!({
                "user": account.to_string(),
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

        finish_transaction(transaction, result).await
    }

    /// Signs a client in as an account whose right to a session another
    /// step already checked, as the Authenticator code does.
    pub async fn issue_session(
        &self,
        account: Id,
        client: SessionClient,
    ) -> Result<(String, Session), IdentityError> {
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let issued =
            issue_session_in(&mut transaction, self.space_id, account, client, None).await?;
        transaction.commit().await?;
        Ok(issued)
    }

    /// Records a session's activity under the current lease proof.
    async fn touch_session(&self, session: Id, now: i64) -> Result<(), IdentityError> {
        self.execute_write(
            space_query(
                self.space_id,
                "UPDATE sessions SET last_seen = ? WHERE id = ? AND last_seen < ?",
            )
            .bind(now)
            .bind(session.to_string())
            .bind(now - SESSION_SEEN_INTERVAL),
        )
        .await?;
        Ok(())
    }
}

/// Inserts a session for an account, inside a transaction or on its own.
pub(super) async fn issue_session_in(
    connection: &mut sqlx::PgConnection,
    space_id: Id,
    account: Id,
    client: SessionClient,
    passkey: Option<&[u8]>,
) -> Result<(String, Session), IdentityError> {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let token = URL_SAFE_NO_PAD.encode(bytes);
    let digest = digest(&token);
    let created_at = Timestamp::now().as_microseconds();
    let session = Session {
        id: Id::new(),
        kind: if client.kind.is_empty() {
            "unknown".to_owned()
        } else {
            client.kind
        },
        name: client.name,
        created_at,
        last_seen: created_at,
        credential_source: None,
    };
    space_query(
        space_id,
        "INSERT INTO sessions \
             (id, token_hash, account_id, kind, name, created_at, last_seen, passkey_id) \
         VALUES (?, ?, ?, ?, ?, ?, ?, ?)",
    )
    .bind(session.id.to_string())
    .bind(digest.as_slice())
    .bind(account.to_string())
    .bind(&session.kind)
    .bind(&session.name)
    .bind(session.created_at)
    .bind(session.last_seen)
    .bind(passkey)
    .execute(&mut *connection)
    .await?;

    Ok((token, session))
}

/// How stale a session's last activity may be before a read writes it.
const SESSION_SEEN_INTERVAL: i64 = 60_000_000;

/// A session that acts at least once in this window stays signed in.
pub const SESSION_IDLE_TTL_SECS: i64 = 30 * 24 * 60 * 60;

/// The cutoffs a live session is newer than: one for its last activity and
/// one for the moment it signed in, both in microseconds.
pub(super) fn liveness_cutoffs(now: i64) -> (i64, i64) {
    (
        now.saturating_sub(SESSION_IDLE_TTL_SECS.saturating_mul(1_000_000)),
        now.saturating_sub(SESSION_AGE_TTL_SECS.saturating_mul(1_000_000)),
    )
}

/// A session signed in longer ago than this ends whatever it did since, so a
/// stolen token cannot act forever.
pub const SESSION_AGE_TTL_SECS: i64 = 180 * 24 * 60 * 60;

/// Records a session's activity at most once a minute, so reading a token
/// does not write on every request.
fn session_from_row(row: &sqlx::postgres::PgRow) -> Result<Session, IdentityError> {
    let id: String = row.try_get("session_id")?;
    Ok(Session {
        id: id.parse().map_err(|_| IdentityError::Corrupt)?,
        kind: row.try_get("kind")?,
        name: row.try_get("name")?,
        created_at: row.try_get("session_created_at")?,
        last_seen: row.try_get("session_last_seen")?,
        credential_source: None,
    })
}
