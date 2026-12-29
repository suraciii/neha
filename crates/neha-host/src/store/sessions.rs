//! Unified SQLite + PostgreSQL storage for Host Sessions, handoffs, and
//! Space Session credentials.

use std::collections::{HashMap, VecDeque};
use std::time::{Duration, Instant};

use neha::id::Id;
use neha::time::Timestamp;
use neha_sql::db::{DbExec, DbRow, batch_chunks};

use super::rows::{account_from_row, parse_revocation_credentials};
use super::{
    Handoff, HostAccount, HostError, HostSession, HostStore, ResolvedSpaceSession,
    SESSION_AGE_TTL_SECS, SESSION_IDLE_TTL_SECS, SessionRevocation, SpaceSession, hash_token,
    random_token,
};

/// How long one remembered Session touch suppresses the next `last_seen`
/// update.
const TOUCH_REFRESH: Duration = Duration::from_secs(60);

/// The largest number of Sessions the in-memory touch memo holds.
const TOUCH_CACHE_LIMIT: usize = 16_384;

const SESSION_SELECT: &str = "SELECT a.id, a.email, a.username, a.display_name, a.password_hash, a.is_operator, \
            a.space_quota, a.status, a.email_verified, a.created_at, \
            s.id AS session_id, s.created_at AS session_created_at, \
            s.last_seen AS session_last_seen, s.kind AS session_kind, \
            s.name AS session_name, s.passkey_id AS session_passkey_id";

fn account_and_session(row: &DbRow) -> Result<(HostAccount, HostSession), HostError> {
    let account = account_from_row(row)?;
    let session = HostSession {
        id: row.get_id("session_id")?,
        account_id: account.id,
        kind: row.get_str("session_kind")?,
        name: row.get_str("session_name")?,
        passkey_id: row.get_opt_bytes("session_passkey_id")?,
        created_at: row.get_i64("session_created_at")?,
        last_seen: row.get_i64("session_last_seen")?,
    };
    Ok((account, session))
}

enum Credential {
    Host,
    Space,
}

/// Bounded in-memory memo of Host Sessions touched within the last minute.
///
/// `touch_session` updates `last_seen` at most once a minute per Session, but
/// every request used to open a write transaction to run that no-op UPDATE.
/// Remembering the last successful touch lets repeat requests return without
/// a transaction. The memo is only an optimization: every liveness and
/// revocation check still reads the database.
#[derive(Default)]
pub(super) struct TouchCache {
    entries: HashMap<Id, Instant>,
    order: VecDeque<Id>,
    /// Counts order scans, so a test proves a miss never pays one.
    #[cfg(test)]
    order_retains: usize,
}

impl TouchCache {
    /// Whether `session` was touched less than one refresh interval ago.
    fn is_fresh(&self, session: Id, now: Instant) -> bool {
        self.entries
            .get(&session)
            .is_some_and(|at| now.saturating_duration_since(*at) < TOUCH_REFRESH)
    }

    /// Records one completed touch, evicting oldest entries when full.
    fn record(&mut self, session: Id, now: Instant) {
        if let Some(at) = self.entries.get_mut(&session) {
            *at = now;
            return;
        }
        while self.entries.len() >= TOUCH_CACHE_LIMIT {
            let Some(oldest) = self.order.pop_front() else {
                break;
            };
            self.entries.remove(&oldest);
        }
        self.entries.insert(session, now);
        self.order.push_back(session);
    }

    /// Drops every remembered touch for the Sessions a revoke or delete ended.
    fn forget(&mut self, sessions: &[Id]) {
        if sessions.is_empty() {
            return;
        }
        let mut removed = false;
        for session in sessions {
            removed |= self.entries.remove(session).is_some();
        }
        if !removed {
            return;
        }
        #[cfg(test)]
        {
            self.order_retains += 1;
        }
        self.order
            .retain(|session| self.entries.contains_key(session));
    }
}

/// Returns the cutoffs a live host session is newer than.
pub(crate) fn liveness_cutoffs(now: i64) -> (i64, i64) {
    (
        now.saturating_sub(SESSION_IDLE_TTL_SECS.saturating_mul(1_000_000)),
        now.saturating_sub(SESSION_AGE_TTL_SECS.saturating_mul(1_000_000)),
    )
}

/// Extracts raw session ID strings and parsed [`Id`]s from a `RETURNING id` result set.
pub(crate) fn extract_session_ids(rows: Vec<DbRow>) -> Result<(Vec<String>, Vec<Id>), HostError> {
    let mut raw_ids = Vec::with_capacity(rows.len());
    let mut ids = Vec::with_capacity(rows.len());
    for row in rows {
        let raw = row.col_str(0)?;
        let id = raw
            .parse()
            .map_err(|_| HostError::Invalid("bad session id".to_owned()))?;
        raw_ids.push(raw);
        ids.push(id);
    }
    Ok((raw_ids, ids))
}

/// Locks and rechecks one live root Session inside an issuance transaction.
pub(crate) async fn lock_live_host_session_in(
    exec: &mut DbExec<'_>,
    account: Id,
    host_session: Id,
) -> Result<bool, HostError> {
    let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
    let mut q = exec.sql();
    q.push(
        "SELECT 1 FROM host_sessions s JOIN host_accounts a ON a.id = s.account_id \
         WHERE s.id = ",
    )
    .bind(host_session)
    .push(" AND s.account_id = ")
    .bind(account)
    .push(" AND a.status = 'active' AND s.last_seen > ")
    .bind(idle)
    .push(" AND s.created_at > ")
    .bind(aged)
    .for_update_of("s");
    Ok(exec.fetch_optional(q).await?.is_some())
}

/// Deletes every Space Session derived from the named root Host Sessions,
/// returning the exact `(space_id, host_session_id)` credentials removed.
pub(crate) async fn delete_space_sessions_for_hosts<T: std::fmt::Display>(
    exec: &mut DbExec<'_>,
    host_session_ids: &[T],
) -> Result<Vec<(Id, Id)>, HostError> {
    if host_session_ids.is_empty() {
        return Ok(Vec::new());
    }
    let id_strings: Vec<String> = host_session_ids.iter().map(ToString::to_string).collect();
    let mut credentials = Vec::new();
    for chunk in batch_chunks(exec.dialect(), &id_strings) {
        let mut q = exec.sql();
        q.push("DELETE FROM space_sessions WHERE host_session_id ")
            .in_strings(chunk)
            .push(" RETURNING space_id, host_session_id");
        let rows = exec.fetch_all(q).await?;
        credentials.extend(parse_revocation_credentials(rows)?);
    }
    super::push_relay::delete_push_relay_channels_for_host_sessions(exec, host_session_ids).await?;
    Ok(credentials)
}

/// Deletes every credential row one Account holds inside an offline recovery
/// transaction. On SQLite, optional tables absent from an older physical schema
/// are skipped without creating or migrating anything.
pub(crate) async fn clear_offline_credentials_in(
    exec: &mut DbExec<'_>,
    account: Id,
    remove_authenticator: bool,
) -> Result<(SessionRevocation, usize, bool), HostError> {
    let mut del_sessions = exec.sql();
    del_sessions
        .push("DELETE FROM host_sessions WHERE account_id = ")
        .bind(account)
        .push(" RETURNING id");
    let (_, sessions) = extract_session_ids(exec.fetch_all(del_sessions).await?)?;

    let mut del_space_sessions = exec.sql();
    del_space_sessions
        .push("DELETE FROM space_sessions WHERE account_id = ")
        .bind(account)
        .push(" RETURNING space_id, host_session_id");
    let credentials = parse_revocation_credentials(exec.fetch_all(del_space_sessions).await?)?;
    super::push_relay::delete_push_relay_channels_for_account(exec, account).await?;

    let mut revoked_handoffs = 0;
    if sqlite_table_exists(exec, "handoffs").await? {
        let mut del_handoffs = exec.sql();
        del_handoffs
            .push("DELETE FROM handoffs WHERE account_id = ")
            .bind(account);
        revoked_handoffs = usize::try_from(exec.execute(del_handoffs).await?).unwrap_or(usize::MAX);
    }

    let mut removed_authenticator = false;
    if remove_authenticator && sqlite_table_exists(exec, "host_authenticators").await? {
        let mut del_auth = exec.sql();
        del_auth
            .push("DELETE FROM host_authenticators WHERE account_id = ")
            .bind(account);
        removed_authenticator = exec.execute(del_auth).await? != 0;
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

pub(crate) async fn sqlite_table_exists(
    exec: &mut DbExec<'_>,
    name: &str,
) -> Result<bool, HostError> {
    if exec.dialect().is_postgres() {
        return Ok(true);
    }
    let mut q = exec.sql();
    q.push("SELECT name FROM sqlite_master WHERE type = 'table' AND name = ")
        .bind(name);
    Ok(exec.fetch_opt_str(q).await?.is_some())
}

impl HostStore {
    /// Forgets remembered touches for the Sessions a write just revoked or
    /// deleted, so a later touch of one of those IDs reads the database again.
    pub(crate) fn forget_touched_sessions(&self, sessions: &[Id]) {
        self.touch_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .forget(sessions);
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
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut check = exec.sql();
            check
                .push("SELECT password_hash, email FROM host_accounts WHERE id = ")
                .bind(account)
                .push(" AND status = 'active'")
                .for_update();
            let Some(row) = exec.fetch_optional(check).await? else {
                return Err(HostError::AccountDisabled);
            };
            let stored = row.get_str("password_hash")?;
            let email = row.get_opt_str("email")?;
            if stored != password_hash
                || expected_email.is_some_and(|expected| email.as_deref() != Some(expected))
            {
                return Err(HostError::AccountDisabled);
            }
            let mut auth_q = exec.sql();
            auth_q
                .push("SELECT EXISTS(SELECT 1 FROM host_authenticators WHERE account_id = ")
                .bind(account)
                .push(" AND confirmed = 1)");
            if exec.fetch_bool(auth_q).await? {
                return Err(HostError::AuthenticatorRequired);
            }
            let mut insert = exec.sql();
            insert
                .insert_unscoped("host_sessions")
                .col("id", id)
                .col("token_hash", token_hash)
                .col("account_id", account)
                .col("kind", kind)
                .col("name", name)
                .col("created_at", now)
                .col("last_seen", now)
                .finish();
            exec.execute(insert).await?;
        }
        tx.commit().await?;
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
        let mut tx = self.begin_write().await?;
        let inserted = {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push(
                "INSERT INTO host_sessions \
                 (id, token_hash, account_id, kind, name, created_at, last_seen) \
                 SELECT ",
            )
            .bind(id)
            .push(", ")
            .bind(token_hash)
            .push(", ")
            .bind(account)
            .push(", ")
            .bind(kind)
            .push(", ")
            .bind(name)
            .push(", ")
            .bind(now)
            .push(", ")
            .bind(now)
            .push(" WHERE EXISTS (SELECT 1 FROM host_accounts WHERE id = ")
            .bind(account)
            .push(" AND status = 'active')");
            exec.execute(q).await?
        };
        if inserted == 0 {
            return Err(HostError::AccountDisabled);
        }
        tx.commit().await?;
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
        let row = {
            let mut read = self.begin_read().await?;
            let mut exec = read.exec();
            let mut q = exec.sql();
            q.push(SESSION_SELECT)
                .push(
                    " FROM host_sessions s JOIN host_accounts a ON a.id = s.account_id \
                 WHERE s.token_hash = ",
                )
                .bind(token_hash)
                .push(" AND s.last_seen > ")
                .bind(idle)
                .push(" AND s.created_at > ")
                .bind(aged)
                .push(" AND a.status = 'active'");
            exec.fetch_optional(q).await?
        };
        let Some(row) = row else {
            return Ok(None);
        };
        let (account, session) = account_and_session(&row)?;
        if session.last_seen
            < Timestamp::now()
                .as_microseconds()
                .saturating_sub(60_000_000)
        {
            self.touch_session(session.id).await?;
        }
        Ok(Some((account, session)))
    }

    /// Returns every live Session of one Account, oldest first.
    pub async fn sessions_for(&self, account: Id) -> Result<Vec<HostSession>, HostError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT id, account_id, kind, name, passkey_id, created_at, last_seen \
             FROM host_sessions WHERE account_id = ",
        )
        .bind(account)
        .push(" AND last_seen > ")
        .bind(idle)
        .push(" AND created_at > ")
        .bind(aged)
        .push(" ORDER BY created_at, id");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(|row| {
                Ok(HostSession {
                    id: row.get_id("id")?,
                    account_id: account,
                    kind: row.get_str("kind")?,
                    name: row.get_str("name")?,
                    passkey_id: row.get_opt_bytes("passkey_id")?,
                    created_at: row.get_i64("created_at")?,
                    last_seen: row.get_i64("last_seen")?,
                })
            })
            .collect()
    }

    /// Returns whether one host session still admits its account.
    pub async fn session_active(&self, session: Id) -> Result<bool, HostError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT 1 FROM host_sessions s JOIN host_accounts a ON a.id = s.account_id \
             WHERE s.id = ",
        )
        .bind(session)
        .push(" AND s.last_seen > ")
        .bind(idle)
        .push(" AND s.created_at > ")
        .bind(aged)
        .push(" AND a.status = 'active'");
        Ok(exec.fetch_optional(q).await?.is_some())
    }

    /// Returns every session identifier one account signed in.
    pub async fn session_ids(&self, account: Id) -> Result<Vec<Id>, HostError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT id FROM host_sessions WHERE account_id = ")
            .bind(account);
        let rows = exec.fetch_all(q).await?;
        rows.into_iter()
            .map(|row| {
                row.col_str(0)?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad session id".to_owned()))
            })
            .collect()
    }

    /// Ends one host session and every Space credential it issued.
    pub async fn revoke_session(
        &self,
        session: Id,
    ) -> Result<Option<SessionRevocation>, HostError> {
        let mut tx = self.begin_write().await?;
        let revoked = 'tx: {
            let mut exec = tx.exec();
            let mut del = exec.sql();
            del.push("DELETE FROM host_sessions WHERE id = ")
                .bind(session)
                .push(" RETURNING id, account_id");
            let Some(row) = exec.fetch_optional(del).await? else {
                break 'tx None;
            };
            let session_id: Id = row
                .col_str(0)?
                .parse()
                .map_err(|_| HostError::Invalid("bad session id".to_owned()))?;
            let account: Id = row
                .col_str(1)?
                .parse()
                .map_err(|_| HostError::Invalid("bad account id".to_owned()))?;
            let mut del_space = exec.sql();
            del_space
                .push("DELETE FROM space_sessions WHERE host_session_id = ")
                .bind(session)
                .push(" RETURNING space_id, host_session_id");
            let credentials = parse_revocation_credentials(exec.fetch_all(del_space).await?)?;
            super::push_relay::delete_push_relay_channels_for_host_sessions(&mut exec, &[session])
                .await?;
            Some(SessionRevocation {
                account_id: account,
                sessions: vec![session_id],
                credentials,
            })
        };
        tx.commit().await?;
        if let Some(revoked) = &revoked {
            self.forget_touched_sessions(&revoked.sessions);
        }
        Ok(revoked)
    }

    /// Revokes one Session only when its Account matches the caller.
    pub async fn revoke_session_for_account(
        &self,
        account: Id,
        session: Id,
    ) -> Result<Option<SessionRevocation>, HostError> {
        let mut tx = self.begin_write().await?;
        let revoked = 'tx: {
            let mut exec = tx.exec();
            let mut del = exec.sql();
            del.push("DELETE FROM host_sessions WHERE id = ")
                .bind(session)
                .push(" AND account_id = ")
                .bind(account)
                .push(" RETURNING id");
            if exec.fetch_opt_str(del).await?.is_none() {
                break 'tx None;
            }
            let mut del_space = exec.sql();
            del_space
                .push("DELETE FROM space_sessions WHERE host_session_id = ")
                .bind(session)
                .push(" RETURNING space_id, host_session_id");
            let credentials = parse_revocation_credentials(exec.fetch_all(del_space).await?)?;
            super::push_relay::delete_push_relay_channels_for_host_sessions(&mut exec, &[session])
                .await?;
            Some(SessionRevocation {
                account_id: account,
                sessions: vec![session],
                credentials,
            })
        };
        tx.commit().await?;
        if let Some(revoked) = &revoked {
            self.forget_touched_sessions(&revoked.sessions);
        }
        Ok(revoked)
    }

    /// Records use of one live host session, at most once a minute.
    pub async fn touch_session(&self, session: Id) -> Result<(), HostError> {
        let now = Timestamp::now().as_microseconds();
        let touch = Instant::now();
        if self
            .touch_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .is_fresh(session, touch)
        {
            return Ok(());
        }
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE host_sessions SET last_seen = ")
                .bind(now)
                .push(" WHERE id = ")
                .bind(session)
                .push(" AND last_seen < ")
                .bind(now.saturating_sub(60_000_000));
            exec.execute(q).await?;
        }
        tx.commit().await?;
        self.touch_cache
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .record(session, touch);
        Ok(())
    }

    /// Ends every host session of one account.
    pub async fn revoke_all(&self, account: Id) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        let sessions = {
            let mut exec = tx.exec();
            let mut check = exec.sql();
            check
                .push("SELECT id FROM host_accounts WHERE id = ")
                .bind(account)
                .for_update();
            if exec.fetch_opt_str(check).await?.is_none() {
                return Ok(());
            }
            let mut del = exec.sql();
            del.push("DELETE FROM host_sessions WHERE account_id = ")
                .bind(account)
                .push(" RETURNING id");
            let (removed_ids, sessions) = extract_session_ids(exec.fetch_all(del).await?)?;
            delete_space_sessions_for_hosts(&mut exec, &removed_ids).await?;
            sessions
        };
        tx.commit().await?;
        self.forget_touched_sessions(&sessions);
        Ok(())
    }

    /// Ends every session of an account when the caller still holds one, and
    /// returns exactly the identifiers this transaction removed.
    pub async fn revoke_all_for_caller(
        &self,
        account: Id,
        caller: Id,
    ) -> Result<Option<SessionRevocation>, HostError> {
        self.revoke_for_caller(account, caller, false).await
    }

    /// End all other clients without revoking this client's Space credentials.
    pub(crate) async fn revoke_others_for_caller(
        &self,
        account: Id,
        caller: Id,
    ) -> Result<Option<SessionRevocation>, HostError> {
        self.revoke_for_caller(account, caller, true).await
    }

    async fn revoke_for_caller(
        &self,
        account: Id,
        caller: Id,
        keep_caller: bool,
    ) -> Result<Option<SessionRevocation>, HostError> {
        let mut tx = self.begin_write().await?;
        let revoked = 'tx: {
            let mut exec = tx.exec();
            let mut active = exec.sql();
            active
                .push("SELECT id FROM host_accounts WHERE id = ")
                .bind(account)
                .push(" AND status = 'active'")
                .for_update();
            if exec.fetch_opt_str(active).await?.is_none() {
                break 'tx None;
            }
            let now = Timestamp::now().as_microseconds();
            let (idle, age) = liveness_cutoffs(now);
            let mut live = exec.sql();
            live.push("SELECT 1 FROM host_sessions WHERE id = ")
                .bind(caller)
                .push(" AND account_id = ")
                .bind(account)
                .push(" AND last_seen > ")
                .bind(idle)
                .push(" AND created_at > ")
                .bind(age)
                .for_update();
            if exec.fetch_optional(live).await?.is_none() {
                break 'tx None;
            }
            let mut del = exec.sql();
            del.push("DELETE FROM host_sessions WHERE account_id = ")
                .bind(account);
            if keep_caller {
                del.push(" AND id <> ").bind(caller);
            }
            del.push(" RETURNING id");
            let (removed_ids, sessions) = extract_session_ids(exec.fetch_all(del).await?)?;
            let credentials = delete_space_sessions_for_hosts(&mut exec, &removed_ids).await?;
            if !keep_caller {
                super::push_relay::delete_push_relay_channels_for_account(&mut exec, account)
                    .await?;
            }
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

    /// Returns the live Account a Host Session admits to one active Space.
    pub async fn host_session_account(
        &self,
        space_id: Id,
        host_session_id: Id,
    ) -> Result<Option<Id>, HostError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT s.account_id FROM host_sessions s \
             JOIN host_accounts a ON a.id = s.account_id \
             JOIN host_spaces sp ON sp.id = ",
        )
        .bind(space_id)
        .push(
            " JOIN space_members m ON m.space_id = sp.id AND m.account_id = s.account_id \
             WHERE s.id = ",
        )
        .bind(host_session_id)
        .push(
            " AND m.left_at IS NULL AND sp.status = 'active' \
               AND sp.deleted_at IS NULL AND s.last_seen > ",
        )
        .bind(idle)
        .push(" AND s.created_at > ")
        .bind(aged)
        .push(" AND a.status = 'active'");
        exec.fetch_opt_str(q)
            .await?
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
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT ss.account_id FROM space_sessions ss \
             JOIN host_sessions s ON s.id = ss.host_session_id \
             JOIN host_accounts a ON a.id = s.account_id \
             JOIN host_spaces sp ON sp.id = ss.space_id \
             JOIN space_members m ON m.space_id = ss.space_id AND m.account_id = ss.account_id \
             WHERE ss.space_id = ",
        )
        .bind(space_id)
        .push(" AND ss.host_session_id = ")
        .bind(host_session_id)
        .push(
            " AND ss.account_id = s.account_id \
               AND m.left_at IS NULL AND sp.status = 'active' AND sp.deleted_at IS NULL \
               AND s.last_seen > ",
        )
        .bind(idle)
        .push(" AND s.created_at > ")
        .bind(aged)
        .push(" AND a.status = 'active'");
        exec.fetch_opt_str(q)
            .await?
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
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT ss.account_id, ss.host_session_id FROM space_sessions ss \
             JOIN host_sessions s ON s.id = ss.host_session_id AND s.account_id = ss.account_id \
             JOIN host_accounts a ON a.id = s.account_id \
             JOIN host_spaces sp ON sp.id = ss.space_id \
             JOIN space_members m ON m.space_id = ss.space_id AND m.account_id = ss.account_id \
             WHERE ss.space_id = ",
        )
        .bind(space_id)
        .push(
            " AND m.left_at IS NULL AND sp.status = 'active' \
               AND sp.deleted_at IS NULL AND s.last_seen > ",
        )
        .bind(idle)
        .push(" AND s.created_at > ")
        .bind(aged)
        .push(" AND a.status = 'active'");
        let rows = exec.fetch_all(q).await?;
        rows.iter()
            .map(|row| {
                let account = row
                    .get_str("account_id")?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))?;
                let session = row
                    .get_str("host_session_id")?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad session id".to_owned()))?;
                Ok((account, session))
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
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT ss.host_session_id FROM space_sessions ss \
             JOIN host_sessions s ON s.id = ss.host_session_id AND s.account_id = ss.account_id \
             JOIN host_accounts a ON a.id = s.account_id \
             JOIN host_spaces sp ON sp.id = ss.space_id \
             JOIN space_members m ON m.space_id = ss.space_id AND m.account_id = ss.account_id \
             WHERE ss.space_id = ",
        )
        .bind(space_id)
        .push(" AND ss.account_id = ")
        .bind(account_id)
        .push(
            " AND m.left_at IS NULL AND sp.status = 'active' AND sp.deleted_at IS NULL \
               AND s.last_seen > ",
        )
        .bind(idle)
        .push(" AND s.created_at > ")
        .bind(aged)
        .push(" AND a.status = 'active'");
        let rows = exec.fetch_all(q).await?;
        rows.into_iter()
            .map(|row| {
                row.col_str(0)?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad session id".to_owned()))
            })
            .collect()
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
        let now = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let inserted = {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push(
                "INSERT INTO handoffs \
                 (code_hash, space_id, account_id, host_session_id, created_at, expires_at) \
                 SELECT ",
            )
            .bind(code_hash)
            .push(", ")
            .bind(space)
            .push(", ")
            .bind(account)
            .push(", ")
            .bind(host_session)
            .push(", ")
            .bind(now)
            .push(", ")
            .bind(expires_at)
            .push(" WHERE EXISTS (SELECT 1 FROM space_members WHERE space_id = ")
            .bind(space)
            .push(" AND account_id = ")
            .bind(account)
            .push(
                " AND left_at IS NULL) \
                 AND EXISTS (SELECT 1 FROM host_spaces WHERE id = ",
            )
            .bind(space)
            .push(" AND status = 'active' AND deleted_at IS NULL)");
            exec.execute(q).await?
        };
        if inserted == 0 {
            return Err(HostError::SpaceNotFound);
        }
        tx.commit().await?;
        Ok(())
    }

    /// Consumes a handoff code for one Space, answering it once.
    pub async fn consume_handoff(
        &self,
        code_hash: &[u8; 32],
        space: Id,
    ) -> Result<Option<Handoff>, HostError> {
        let now = Timestamp::now().as_microseconds();
        let mut tx = self.begin_write().await?;
        let handoff = 'tx: {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE handoffs SET consumed_at = ")
                .bind(now)
                .push(" WHERE code_hash = ")
                .bind(code_hash)
                .push(" AND space_id = ")
                .bind(space)
                .push(" AND consumed_at IS NULL AND expires_at > ")
                .bind(now)
                .push(" RETURNING account_id, host_session_id");
            let Some(row) = exec.fetch_optional(q).await? else {
                break 'tx None;
            };
            Some(Handoff {
                account_id: row
                    .get_str("account_id")?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad account id".to_owned()))?,
                host_session_id: row
                    .get_str("host_session_id")?
                    .parse()
                    .map_err(|_| HostError::Invalid("bad session id".to_owned()))?,
            })
        };
        tx.commit().await?;
        Ok(handoff)
    }

    /// Stores a Space credential for one host session, returning its token.
    ///
    /// Both entry points share one `INSERT ... SELECT`: the credential never
    /// appears without the Membership it names. A handoff caller also passes
    /// the consumed handoff code, which the same statement rechecks.
    async fn issue_space_session_row(
        &self,
        space: Id,
        account: Id,
        host_session: Id,
        handoff_code_hash: Option<&[u8; 32]>,
    ) -> Result<String, HostError> {
        let token = random_token();
        let token_hash = hash_token(&token);
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            if !lock_live_host_session_in(&mut exec, account, host_session).await? {
                return Err(HostError::SpaceNotFound);
            }
            let now = Timestamp::now().as_microseconds();
            let mut q = exec.sql();
            q.push(
                "INSERT INTO space_sessions \
                 (id, token_hash, space_id, account_id, host_session_id, created_at, last_seen) \
                 SELECT ",
            )
            .bind(Id::new())
            .push(", ")
            .bind(&token_hash)
            .push(", ")
            .bind(space)
            .push(", ")
            .bind(account)
            .push(", ")
            .bind(host_session)
            .push(", ")
            .bind(now)
            .push(", ")
            .bind(now)
            .push(" WHERE EXISTS (SELECT 1 FROM space_members WHERE space_id = ")
            .bind(space)
            .push(" AND account_id = ")
            .bind(account)
            .push(" AND left_at IS NULL)");
            if let Some(code_hash) = handoff_code_hash {
                q.push(" AND EXISTS (SELECT 1 FROM handoffs WHERE code_hash = ")
                    .bind(code_hash)
                    .push(" AND space_id = ")
                    .bind(space)
                    .push(" AND account_id = ")
                    .bind(account)
                    .push(" AND host_session_id = ")
                    .bind(host_session)
                    .push(" AND consumed_at IS NOT NULL)");
            }
            if exec.execute(q).await? == 0 {
                return Err(HostError::SpaceNotFound);
            }
        }
        tx.commit().await?;
        Ok(token)
    }

    /// Stores a Space credential for one host session, returning its token.
    pub async fn issue_space_session(
        &self,
        space: Id,
        account: Id,
        host_session: Id,
    ) -> Result<String, HostError> {
        self.issue_space_session_row(space, account, host_session, None)
            .await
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
        self.issue_space_session_row(space, account, host_session, Some(code_hash))
            .await
    }

    /// Resolves a Space credential to the host session behind it.
    pub async fn resolve_space_session(
        &self,
        space: Id,
        token: &str,
    ) -> Result<Option<SpaceSession>, HostError> {
        let token_hash = hash_token(token);
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT space_id, account_id, host_session_id FROM space_sessions WHERE token_hash = ",
        )
        .bind(&token_hash)
        .push(" AND space_id = ")
        .bind(space);
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        Ok(Some(SpaceSession {
            space_id: row
                .get_str("space_id")?
                .parse()
                .map_err(|_| HostError::Invalid("bad space id".to_owned()))?,
            account_id: row
                .get_str("account_id")?
                .parse()
                .map_err(|_| HostError::Invalid("bad account id".to_owned()))?,
            host_session_id: row
                .get_str("host_session_id")?
                .parse()
                .map_err(|_| HostError::Invalid("bad session id".to_owned()))?,
        }))
    }

    /// Resolves one live Space credential with its Host Session and Account.
    ///
    /// One JOIN answers everything the delegated Space authentication needs:
    /// the Space session, its root Host Session, the Account, the active and
    /// undeleted Space, and the live Membership. A revoked credential, an
    /// expired root Session, a disabled Account, a disabled or deleted Space,
    /// or a departed Member all return `None`; the caller fails closed.
    pub async fn resolve_space_session_full(
        &self,
        space: Id,
        token_hash: &[u8; 32],
    ) -> Result<Option<ResolvedSpaceSession>, HostError> {
        self.resolve_member_session(space, token_hash, Credential::Space)
            .await
    }

    /// Resolves a native bearer without touching it. The Space records use
    /// after the local identity has also been resolved.
    pub async fn resolve_host_session_full(
        &self,
        space: Id,
        token_hash: &[u8; 32],
    ) -> Result<Option<ResolvedSpaceSession>, HostError> {
        self.resolve_member_session(space, token_hash, Credential::Host)
            .await
    }

    async fn resolve_member_session(
        &self,
        space: Id,
        token_hash: &[u8; 32],
        credential: Credential,
    ) -> Result<Option<ResolvedSpaceSession>, HostError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(SESSION_SELECT);
        match credential {
            // Like space_membership_in, admit the original Owner of a Space
            // predating the directory. A derived credential always needs a row.
            Credential::Host => q.push(
                ", COALESCE(m.role, 'owner') AS role \
                 FROM host_sessions s JOIN host_accounts a ON a.id = s.account_id \
                 JOIN host_spaces sp ON sp.id = ",
            ).bind(space).push(
                " LEFT JOIN space_members m ON m.space_id = sp.id AND m.account_id = a.id \
                                            AND m.left_at IS NULL \
                  WHERE (m.account_id IS NOT NULL OR sp.owner_account_id = a.id) AND s.token_hash = ",
            ),
            Credential::Space => q.push(
                ", m.role FROM space_sessions ss \
                 JOIN host_sessions s ON s.id = ss.host_session_id AND s.account_id = ss.account_id \
                 JOIN host_accounts a ON a.id = ss.account_id \
                 JOIN host_spaces sp ON sp.id = ss.space_id \
                 JOIN space_members m ON m.space_id = sp.id AND m.account_id = a.id \
                 WHERE m.left_at IS NULL AND ss.space_id = ",
            ).bind(space).push(" AND ss.token_hash = "),
        };
        q.bind(token_hash)
            .push(" AND sp.status = 'active' AND sp.deleted_at IS NULL AND s.last_seen > ")
            .bind(idle)
            .push(" AND s.created_at > ")
            .bind(aged)
            .push(" AND a.status = 'active'");
        let Some(row) = exec.fetch_optional(q).await? else {
            return Ok(None);
        };
        let (account, session) = account_and_session(&row)?;
        Ok(Some(ResolvedSpaceSession {
            account,
            session,
            role: row.get_str("role")?,
        }))
    }

    /// Ends every credential for one host session in one Space, leaving the
    /// root session and the same host session's other Spaces signed in.
    pub async fn revoke_space_session(&self, space: Id, host_session: Id) -> Result<(), HostError> {
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut del_sessions = exec.sql();
            del_sessions
                .push("DELETE FROM space_sessions WHERE space_id = ")
                .bind(space)
                .push(" AND host_session_id = ")
                .bind(host_session);
            exec.execute(del_sessions).await?;

            // A handoff that has not been exchanged yet would mint a fresh Space
            // credential after the sign-out. Consumed handoffs are already dead.
            let mut del_handoffs = exec.sql();
            del_handoffs
                .push("DELETE FROM handoffs WHERE space_id = ")
                .bind(space)
                .push(" AND host_session_id = ")
                .bind(host_session);
            exec.execute(del_handoffs).await?;
        }
        super::push_relay::delete_push_relay_channels_for_space_session(
            &mut tx.exec(),
            space,
            host_session,
        )
        .await?;
        tx.commit().await?;
        Ok(())
    }

    /// Deletes expired root Sessions, their derived Space credentials,
    /// orphaned Space credentials, and expired handoffs.
    ///
    /// Keep consumed handoffs until expiry: issuing a Space credential
    /// rechecks that row. Only the derived credentials need an orphan sweep.
    pub async fn prune_expired_sessions(&self, now: i64) -> Result<(), HostError> {
        let (idle, aged) = liveness_cutoffs(now);
        let mut tx = self.begin_write().await?;
        let sessions = {
            let mut exec = tx.exec();
            let mut expired = exec.sql();
            expired
                .push("DELETE FROM host_sessions WHERE last_seen <= ")
                .bind(idle)
                .push(" OR created_at <= ")
                .bind(aged)
                .push(" RETURNING id");
            let (_, sessions) = extract_session_ids(exec.fetch_all(expired).await?)?;
            super::push_relay::delete_push_relay_channels_for_host_sessions(&mut exec, &sessions)
                .await?;
            let mut orphans = exec.sql();
            orphans.push(
                "DELETE FROM space_sessions WHERE NOT EXISTS \
                 (SELECT 1 FROM host_sessions s WHERE s.id = space_sessions.host_session_id)",
            );
            exec.execute(orphans).await?;
            let mut expired_handoffs = exec.sql();
            expired_handoffs
                .push("DELETE FROM handoffs WHERE expires_at <= ")
                .bind(now);
            exec.execute(expired_handoffs).await?;
            sessions
        };
        tx.commit().await?;
        self.forget_touched_sessions(&sessions);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn touch_cache_throttles_a_session_for_one_minute_and_forgets_it() {
        let mut cache = TouchCache::default();
        let session = Id::new();
        let now = Instant::now();
        assert!(!cache.is_fresh(session, now));
        cache.record(session, now);
        assert!(cache.is_fresh(session, now + Duration::from_secs(59)));
        assert!(!cache.is_fresh(session, now + Duration::from_secs(60)));
        cache.forget(&[session]);
        assert!(!cache.is_fresh(session, now + Duration::from_secs(1)));
    }

    #[test]
    fn touch_cache_evicts_the_oldest_entry_at_its_bound() {
        let mut cache = TouchCache::default();
        let now = Instant::now();
        let first = Id::new();
        cache.record(first, now);
        for _ in 1..TOUCH_CACHE_LIMIT {
            cache.record(Id::new(), now);
        }
        assert_eq!(cache.entries.len(), TOUCH_CACHE_LIMIT);
        let newest = Id::new();
        cache.record(newest, now);
        assert_eq!(cache.entries.len(), TOUCH_CACHE_LIMIT);
        assert_eq!(cache.order.len(), TOUCH_CACHE_LIMIT);
        assert!(!cache.is_fresh(first, now + Duration::from_secs(1)));
        assert!(cache.is_fresh(newest, now + Duration::from_secs(1)));
    }

    #[test]
    fn touch_cache_forget_misses_do_not_scan_the_order() {
        let mut cache = TouchCache::default();
        let now = Instant::now();
        let session = Id::new();
        cache.record(session, now);
        cache.forget(&[Id::new()]);
        assert_eq!(
            cache.order_retains, 0,
            "a forget that removed nothing does not scan the order"
        );
        assert!(cache.is_fresh(session, now + Duration::from_secs(1)));
        assert_eq!(cache.order.len(), 1);

        cache.forget(&[session, Id::new()]);
        assert_eq!(
            cache.order_retains, 1,
            "a forget that removed a Session compacts the order once"
        );
        assert!(!cache.is_fresh(session, now + Duration::from_secs(1)));
        assert!(cache.order.is_empty());
    }
}
