//! PostgreSQL implementation of the Identity storage seam.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::role::Role;
use serde_json::Value;
use sqlx::postgres::{PgConnection, PgQueryResult};
use sqlx::{PgPool, Row};
use tokio::sync::OwnedSemaphorePermit;

use crate::passkey::PasskeyView;
use crate::postgres::{PgQuery, space_query, space_query_scalar};

use super::{
    Account, AuthenticatorSeed, DEVICE_BYTES, IdentityBackend, IdentityBackendInternal,
    IdentityError, InvitationNotice, LocalTicketClaim, MAX_LOCAL_TICKETS_PER_OWNER, PasskeyUpdate,
    SessionClient, StoredPasskey, digest, normalize_code, now, random_base64, random_code,
};

pub(crate) mod account;
pub(crate) mod delegated;
pub(crate) mod device_login;
pub(crate) mod invitation;
pub(crate) mod invitations;
pub(crate) mod pairing;
pub(crate) mod sessions;

pub(crate) use account::{AuthenticatorChange, AuthenticatorStarted, Login};
pub(crate) use device_login::{DeviceLoginPreview, DeviceLoginStart, DeviceLoginState};
pub(crate) use invitations::{Invitation, InvitationCreated, InvitationRevoked};
pub(crate) use pairing::{
    MAX_CODE_TRIES, MAX_PENDING_PAIRINGS, MAX_PENDING_PER_SOURCE, PAIRING_TTL_SECS, PairingClaim,
    PairingRequest, PairingStart, PairingState,
};
pub(crate) use sessions::{Authenticated, Session};

use self::sessions as session;
use account::account_from_row;

/// The PostgreSQL Identity backend.
pub(crate) struct PostgresIdentity {
    pool: PgPool,
    space_id: Id,
    fencing_token: Option<i64>,
}

impl PostgresIdentity {
    /// Opens the Identity tables in the process-wide PostgreSQL pool.
    #[cfg(test)]
    pub async fn open_postgres(pool: PgPool, space_id: Id) -> Result<Self, IdentityError> {
        let fencing_token: i64 =
            space_query_scalar(space_id, "SELECT fencing_token FROM space_leases")
                .fetch_one(&pool)
                .await?;
        Ok(Self {
            pool,
            space_id,
            fencing_token: Some(fencing_token),
        })
    }

    /// Opens Identity access with the exact token acquired by this Space.
    pub async fn open_postgres_fenced(
        pool: PgPool,
        space_id: Id,
        fencing_token: u64,
    ) -> Result<Self, IdentityError> {
        Ok(Self {
            pool,
            space_id,
            fencing_token: Some(i64::try_from(fencing_token).map_err(|_| IdentityError::Corrupt)?),
        })
    }

    /// Opens read-only Identity access without taking a writer lease.
    pub fn open_read_only(pool: PgPool, space_id: Id) -> Self {
        Self {
            pool,
            space_id,
            fencing_token: None,
        }
    }

    async fn begin_permitted(
        &self,
    ) -> Result<
        (
            OwnedSemaphorePermit,
            sqlx::Transaction<'static, sqlx::Postgres>,
        ),
        IdentityError,
    > {
        let permit = crate::postgres::space_semaphore(self.space_id)
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| IdentityError::Corrupt)?;
        let mut transaction = self.pool.begin().await?;
        let token = self.fencing_token.ok_or(IdentityError::Fenced)?;
        let owned: Option<i64> = space_query_scalar(
            self.space_id,
            "SELECT 1 FROM space_leases WHERE fencing_token = ? FOR SHARE",
        )
        .bind(token)
        .fetch_optional(&mut *transaction)
        .await?;
        if owned.is_none() {
            return Err(IdentityError::Fenced);
        }
        Ok((permit, transaction))
    }

    /// Runs one standalone Identity mutation under the same lease proof.
    async fn execute_write(&self, query: PgQuery) -> Result<PgQueryResult, IdentityError> {
        let (_permit, mut transaction) = self.begin_permitted().await?;
        let result = query.execute(&mut *transaction).await;
        finish_transaction(transaction, result.map_err(IdentityError::Database)).await
    }

    /// Forgets every local ticket.
    ///
    /// A local ticket is bound to one start of the Space, so a new start
    /// forgets whatever a previous one left before it issues its own.
    pub async fn clear_local_tickets(&self) -> Result<(), IdentityError> {
        self.execute_write(space_query(self.space_id, "DELETE FROM computer_tickets"))
            .await?;

        Ok(())
    }

    /// Stores the digest of a local ticket for `ttl`, owned by `owner`.
    ///
    /// Returns the digest, which lets the caller delete the exact file it
    /// wrote. Every issue also drops tickets that have expired and keeps at
    /// most [`MAX_LOCAL_TICKETS_PER_OWNER`] unused ones per owner, so a caller
    /// that keeps asking cannot make stale rows accumulate.
    pub async fn remember_local_ticket(
        &self,
        ticket: &str,
        owner: Id,
        ttl: Duration,
    ) -> Result<[u8; 32], IdentityError> {
        let ticket_hash = digest(ticket);
        let owner_bytes = owner.to_string().into_bytes();
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            let now = now();
            let expires_at = now.saturating_add(i64::try_from(ttl.as_micros()).unwrap_or(i64::MAX));
            space_query(
                self.space_id,
                "DELETE FROM computer_tickets WHERE expires_at <= ?",
            )
            .bind(now)
            .execute(&mut *transaction)
            .await?;
            let held: i64 = space_query_scalar(
                self.space_id,
                "SELECT COUNT(*) FROM computer_tickets WHERE owner = ?",
            )
            .bind(&owner_bytes)
            .fetch_one(&mut *transaction)
            .await?;
            if held >= MAX_LOCAL_TICKETS_PER_OWNER {
                let excess = held - (MAX_LOCAL_TICKETS_PER_OWNER - 1);
                space_query(
                    self.space_id,
                    "DELETE FROM computer_tickets WHERE ticket_hash IN (\
                     SELECT ticket_hash FROM computer_tickets WHERE owner = ? \
                     ORDER BY created_at ASC, ticket_hash ASC LIMIT ?)",
                )
                .bind(&owner_bytes)
                .bind(excess)
                .execute(&mut *transaction)
                .await?;
            }
            space_query(
                self.space_id,
                "INSERT INTO computer_tickets (ticket_hash, owner, created_at, expires_at) \
                 VALUES (?, ?, ?, ?)",
            )
            .bind(ticket_hash.as_slice())
            .bind(&owner_bytes)
            .bind(now)
            .bind(expires_at)
            .execute(&mut *transaction)
            .await?;

            Ok(ticket_hash)
        }
        .await;

        finish_transaction(transaction, result).await
    }

    /// Claims a local ticket, returning its owner and digest once.
    ///
    /// An unknown, expired, or already claimed ticket gives `None`. Expired
    /// rows are dropped in the same immediate transaction, so the delete and
    /// the expiry check cannot race another pairing.
    pub async fn claim_local_ticket(
        &self,
        ticket: &str,
    ) -> Result<Option<(Id, [u8; 32])>, IdentityError> {
        let ticket_hash = digest(ticket);
        let now = now();
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            space_query(
                self.space_id,
                "DELETE FROM computer_tickets WHERE expires_at <= ?",
            )
            .bind(now)
            .execute(&mut *transaction)
            .await?;
            let owner: Option<Vec<u8>> = space_query_scalar(
                self.space_id,
                "SELECT owner FROM computer_tickets WHERE ticket_hash = ?",
            )
            .bind(ticket_hash.as_slice())
            .fetch_optional(&mut *transaction)
            .await?;
            let Some(owner) = owner else {
                return Ok(None);
            };
            let owner = String::from_utf8(owner).map_err(|_| IdentityError::Corrupt)?;
            let deleted = space_query(
                self.space_id,
                "DELETE FROM computer_tickets WHERE ticket_hash = ?",
            )
            .bind(ticket_hash.as_slice())
            .execute(&mut *transaction)
            .await?;
            if deleted.rows_affected() != 1 {
                return Ok(None);
            }
            let owner = owner.parse::<Id>().map_err(|_| IdentityError::Corrupt)?;

            Ok(Some((owner, ticket_hash)))
        }
        .await;

        finish_transaction(transaction, result).await
    }

    /// Deletes tokens whose Computer the record does not hold.
    ///
    /// A pairing writes its token before the `ComputerCreated` event and rolls
    /// it back when the append fails, but a crash between the two can leave a
    /// final token with no Computer. The record is the truth: anything the
    /// replay no longer names is forgotten here, before the Space serves.
    /// Returns how many rows were removed.
    pub async fn forget_unrecorded_computer_tokens(
        &self,
        recorded: &[Id],
    ) -> Result<usize, IdentityError> {
        let computers: Vec<String> = space_query_scalar(
            self.space_id,
            "SELECT DISTINCT computer_id FROM computer_tokens",
        )
        .fetch_all(&self.pool)
        .await?;
        let recorded: std::collections::HashSet<String> =
            recorded.iter().map(ToString::to_string).collect();
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let mut removed = 0;
        for computer in computers {
            if !recorded.contains(&computer) {
                removed += space_query(
                    self.space_id,
                    "DELETE FROM computer_tokens WHERE computer_id = ?",
                )
                .bind(&computer)
                .execute(&mut *transaction)
                .await?
                .rows_affected() as usize;
            }
        }
        transaction.commit().await?;

        Ok(removed)
    }

    /// Records the final token of a Computer created by a local pairing.
    ///
    /// Local pairing has no device code to wait on, so the token is final at
    /// once; the record's `ComputerCreated` is what makes it meaningful.
    pub async fn record_computer_token(
        &self,
        computer: Id,
        credential: &str,
    ) -> Result<(), IdentityError> {
        self.execute_write(
            space_query(
                self.space_id,
                "INSERT INTO computer_tokens (token_hash, computer_id, created_at, finalized) \
                 VALUES (?, ?, ?, 1)",
            )
            .bind(digest(credential).as_slice())
            .bind(computer.to_string())
            .bind(now()),
        )
        .await?;

        Ok(())
    }

    /// Records a worker's token when this record does not hold it yet.
    ///
    /// A Supervisor keeps the token in the Space's private state so a restart
    /// can hand the same credential to the worker container again.
    pub async fn ensure_computer_token(
        &self,
        computer: Id,
        credential: &str,
    ) -> Result<(), IdentityError> {
        self.execute_write(
            space_query(
                self.space_id,
                "INSERT OR IGNORE INTO computer_tokens \
                 (token_hash, computer_id, created_at, finalized) VALUES (?, ?, ?, 1)",
            )
            .bind(digest(credential).as_slice())
            .bind(computer.to_string())
            .bind(now()),
        )
        .await?;

        Ok(())
    }

    /// Forgets a Computer token whose Computer could not be recorded.
    pub async fn forget_computer_token(&self, credential: &str) -> Result<(), IdentityError> {
        self.execute_write(
            space_query(
                self.space_id,
                "DELETE FROM computer_tokens WHERE token_hash = ?",
            )
            .bind(digest(credential).as_slice()),
        )
        .await?;

        Ok(())
    }

    /// Forgets a Local Computer's token and every pairing row that could
    /// restore it.
    ///
    /// A revoke must survive a restart: the start-up reconciliation rebuilds a
    /// token from any claim that names a recorded Computer, so the token row,
    /// its claims, and an unclaimed row carrying the same token hash are all
    /// removed in one transaction. The Computer record itself stays; its Bots
    /// wait for it like any offline Computer. Idempotent: revoking again
    /// removes what is already gone and reports no token.
    pub async fn revoke_computer(&self, computer: Id) -> Result<bool, IdentityError> {
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            let hashes: Vec<Vec<u8>> = space_query_scalar(
                self.space_id,
                "SELECT token_hash FROM computer_tokens WHERE computer_id = ?",
            )
            .bind(computer.to_string())
            .fetch_all(&mut *transaction)
            .await?;
            let removed_token = space_query(
                self.space_id,
                "DELETE FROM computer_tokens WHERE computer_id = ?",
            )
            .bind(computer.to_string())
            .execute(&mut *transaction)
            .await?
            .rows_affected()
                > 0;
            space_query(
                self.space_id,
                "DELETE FROM computer_codes WHERE computer = ?",
            )
            .bind(computer.to_string())
            .execute(&mut *transaction)
            .await?;
            // A pairing started by the same machine but not approved yet
            // holds the same token hash; approving it after the revoke would
            // mint a fresh token the old daemon could use. Forget it too.
            for hash in hashes {
                space_query(
                    self.space_id,
                    "DELETE FROM computer_codes WHERE token_hash = ?",
                )
                .bind(hash)
                .execute(&mut *transaction)
                .await?;
            }

            Ok(removed_token)
        }
        .await;
        finish_transaction(transaction, result).await
    }

    /// Returns the Computer a machine token belongs to.
    pub async fn authenticate_computer(&self, token: &str) -> Result<Option<Id>, IdentityError> {
        let digest = digest(token);
        let computer: Option<String> = space_query_scalar(
            self.space_id,
            "SELECT computer_id FROM computer_tokens WHERE token_hash = ? AND finalized = 1",
        )
        .bind(digest.as_slice())
        .fetch_optional(&self.pool)
        .await?;

        computer
            .map(|computer| computer.parse().map_err(|_| IdentityError::Corrupt))
            .transpose()
    }

    /// Returns the answer one of the account's commands recorded, for a
    /// handler that must not repeat its own effects before its transaction
    /// says so.
    pub async fn recorded_answer(
        &self,
        command: Id,
        fingerprint: &str,
        account: Id,
    ) -> Result<Option<Value>, IdentityError> {
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let answer = recorded_identity_command(
            &mut transaction,
            self.space_id,
            command,
            fingerprint,
            account,
        )
        .await?;
        transaction.commit().await?;
        Ok(answer)
    }
}

/// Serializes one named invariant across independent PostgreSQL transactions.
pub(super) async fn lock_invariant(
    connection: &mut PgConnection,
    key: &str,
) -> Result<(), IdentityError> {
    sqlx::query("SELECT pg_advisory_xact_lock(hashtext($1))")
        .bind(key)
        .execute(connection)
        .await?;
    Ok(())
}

/// Commits `result`'s transaction, or rolls it back when it carries an error.
async fn finish_transaction<T>(
    transaction: sqlx::Transaction<'static, sqlx::Postgres>,
    result: Result<T, IdentityError>,
) -> Result<T, IdentityError> {
    match result {
        Ok(value) => {
            transaction.commit().await?;
            Ok(value)
        }
        Err(error) => {
            let _ = transaction.rollback().await;
            Err(error)
        }
    }
}

/// Returns the answer one of the account's commands recorded.
async fn recorded_identity_command(
    connection: &mut sqlx::PgConnection,
    space_id: Id,
    command: Id,
    fingerprint: &str,
    account: Id,
) -> Result<Option<Value>, IdentityError> {
    let row = space_query(
        space_id,
        "SELECT fingerprint, result FROM commands WHERE command_id = ?",
    )
    .bind(command.to_string())
    .fetch_optional(&mut *connection)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let answer: Option<String> = row.try_get("result")?;
    let answer = answer.ok_or(IdentityError::Corrupt)?;
    let answer: Value = serde_json::from_str(&answer).map_err(|_| IdentityError::Corrupt)?;
    if answer.get("user").and_then(Value::as_str) != Some(account.to_string().as_str()) {
        return Err(IdentityError::Forbidden);
    }
    let stored: String = row.try_get("fingerprint")?;
    if stored != fingerprint {
        return Err(IdentityError::CommandConflict);
    }

    Ok(Some(answer))
}

/// Returns whether a session still signs its account in, inside the caller's
/// write transaction.
async fn caller_live(
    connection: &mut sqlx::PgConnection,
    space_id: Id,
    account: Id,
    session: Id,
) -> Result<bool, IdentityError> {
    let live: Option<i64> = space_query_scalar(
        space_id,
        "SELECT 1 FROM sessions WHERE id = ? AND account_id = ?",
    )
    .bind(session.to_string())
    .bind(account.to_string())
    .fetch_optional(&mut *connection)
    .await?;

    Ok(live.is_some())
}

/// Records a command's answer in the transaction that changed the identity.
async fn record_command_answer(
    connection: &mut sqlx::PgConnection,
    space_id: Id,
    command: Id,
    fingerprint: &str,
    answer: &Value,
) -> Result<(), IdentityError> {
    let stored = serde_json::to_string(answer).map_err(|_| IdentityError::Corrupt)?;
    space_query(
        space_id,
        "INSERT INTO commands (command_id, fingerprint, first_seq, last_seq, result) \
         VALUES (?, ?, 0, 0, ?)",
    )
    .bind(command.to_string())
    .bind(fingerprint)
    .bind(stored)
    .execute(&mut *connection)
    .await?;

    Ok(())
}

impl IdentityBackend for PostgresIdentity {
    fn clear_local_tickets(&self) -> BoxFuture<'_, Result<(), IdentityError>> {
        Box::pin(self.clear_local_tickets())
    }
    fn remember_local_ticket<'a>(
        &'a self,
        ticket: &'a str,
        owner: Id,
        ttl: Duration,
    ) -> BoxFuture<'a, Result<[u8; 32], IdentityError>> {
        Box::pin(self.remember_local_ticket(ticket, owner, ttl))
    }
    fn claim_local_ticket<'a>(
        &'a self,
        ticket: &'a str,
    ) -> BoxFuture<'a, Result<Option<LocalTicketClaim>, IdentityError>> {
        Box::pin(self.claim_local_ticket(ticket))
    }
    fn forget_unrecorded_computer_tokens<'a>(
        &'a self,
        recorded: &'a [Id],
    ) -> BoxFuture<'a, Result<usize, IdentityError>> {
        Box::pin(self.forget_unrecorded_computer_tokens(recorded))
    }
    fn record_computer_token<'a>(
        &'a self,
        computer: Id,
        credential: &'a str,
    ) -> BoxFuture<'a, Result<(), IdentityError>> {
        Box::pin(self.record_computer_token(computer, credential))
    }
    fn ensure_computer_token<'a>(
        &'a self,
        computer: Id,
        credential: &'a str,
    ) -> BoxFuture<'a, Result<(), IdentityError>> {
        Box::pin(self.ensure_computer_token(computer, credential))
    }
    fn forget_computer_token<'a>(
        &'a self,
        credential: &'a str,
    ) -> BoxFuture<'a, Result<(), IdentityError>> {
        Box::pin(self.forget_computer_token(credential))
    }
    fn revoke_computer(&self, computer: Id) -> BoxFuture<'_, Result<bool, IdentityError>> {
        Box::pin(self.revoke_computer(computer))
    }
    fn authenticate_computer<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<Id>, IdentityError>> {
        Box::pin(self.authenticate_computer(token))
    }
    fn recorded_answer<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        account: Id,
    ) -> BoxFuture<'a, Result<Option<Value>, IdentityError>> {
        Box::pin(self.recorded_answer(command, fingerprint, account))
    }
    fn has_accounts(&self) -> BoxFuture<'_, Result<bool, IdentityError>> {
        Box::pin(self.has_accounts())
    }
    fn create_owner<'a>(
        &'a self,
        display_name: &'a str,
        password: &'a str,
    ) -> BoxFuture<'a, Result<(Account, String), IdentityError>> {
        Box::pin(self.create_owner(display_name, password))
    }
    fn create_owner_with<'a>(
        &'a self,
        display_name: &'a str,
        password: &'a str,
        client: SessionClient,
    ) -> BoxFuture<'a, Result<(Account, String), IdentityError>> {
        Box::pin(self.create_owner_with(display_name, password, client))
    }

    fn create_invited<'a>(
        &'a self,
        id: Id,
        display_name: &'a str,
        password: &'a str,
    ) -> BoxFuture<'a, Result<(Account, String), IdentityError>> {
        Box::pin(self.create_invited(id, display_name, password))
    }
    fn create_invited_with<'a>(
        &'a self,
        id: Id,
        display_name: &'a str,
        password: &'a str,
        client: SessionClient,
    ) -> BoxFuture<'a, Result<(Account, String), IdentityError>> {
        Box::pin(self.create_invited_with(id, display_name, password, client))
    }
    fn login<'a>(
        &'a self,
        display_name: &'a str,
        password: &'a str,
    ) -> BoxFuture<'a, Result<(Account, String), IdentityError>> {
        Box::pin(self.login(display_name, password))
    }
    fn login_with<'a>(
        &'a self,
        display_name: &'a str,
        password: &'a str,
        client: SessionClient,
    ) -> BoxFuture<'a, Result<Login, IdentityError>> {
        Box::pin(self.login_with(display_name, password, client))
    }
    fn owner_account(&self) -> BoxFuture<'_, Result<Option<Account>, IdentityError>> {
        Box::pin(self.owner_account())
    }
    fn account_ids(&self) -> BoxFuture<'_, Result<Vec<Id>, IdentityError>> {
        Box::pin(self.account_ids())
    }
    fn forget_account(&self, account: Id) -> BoxFuture<'_, Result<(), IdentityError>> {
        Box::pin(self.forget_account(account))
    }
    fn set_role(&self, account: Id, role: Role) -> BoxFuture<'_, Result<bool, IdentityError>> {
        Box::pin(self.set_role(account, role))
    }
    fn sync_roles<'a>(
        &'a self,
        roles: &'a [(Id, Role)],
    ) -> BoxFuture<'a, Result<usize, IdentityError>> {
        Box::pin(self.sync_roles(roles))
    }
    fn change_password_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        account: Id,
        current_session: Id,
        current_password: &'a str,
        new_password: &'a str,
    ) -> BoxFuture<'a, Result<Value, IdentityError>> {
        Box::pin(self.change_password_for_command(
            command,
            fingerprint,
            account,
            current_session,
            current_password,
            new_password,
        ))
    }
    fn set_authenticator_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        account: Id,
        sealed: &'a [u8],
    ) -> BoxFuture<'a, Result<AuthenticatorStarted, IdentityError>> {
        Box::pin(self.set_authenticator_for_command(command, fingerprint, account, sealed))
    }
    fn account_by_name<'a>(
        &'a self,
        display_name: &'a str,
    ) -> BoxFuture<'a, Result<Option<Account>, IdentityError>> {
        Box::pin(self.account_by_name(display_name))
    }
    fn add_passkey<'a>(
        &'a self,
        account: Id,
        session: Id,
        credential_id: &'a [u8],
        passkey: &'a str,
        name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<i64, IdentityError>> {
        Box::pin(self.add_passkey(account, session, credential_id, passkey, name))
    }
    fn finish_passkey_sign_in<'a>(
        &'a self,
        account: Id,
        credential_id: &'a [u8],
        client: SessionClient,
        update: PasskeyUpdate<'a>,
    ) -> BoxFuture<'a, Result<String, IdentityError>> {
        Box::pin(self.finish_passkey_sign_in(account, credential_id, client, update))
    }
    fn passkeys(&self, account: Id) -> BoxFuture<'_, Result<Vec<StoredPasskey>, IdentityError>> {
        Box::pin(self.passkeys(account))
    }
    fn passkey_views(
        &self,
        account: Id,
        current_session: Id,
    ) -> BoxFuture<'_, Result<Vec<PasskeyView>, IdentityError>> {
        Box::pin(self.passkey_views(account, current_session))
    }

    fn rename_passkey<'a>(
        &'a self,
        account: Id,
        session: Id,
        credential_id: &'a [u8],
        name: Option<&'a str>,
    ) -> BoxFuture<'a, Result<bool, IdentityError>> {
        Box::pin(self.rename_passkey(account, session, credential_id, name))
    }
    fn remove_passkey<'a>(
        &'a self,
        account: Id,
        credential_id: &'a [u8],
    ) -> BoxFuture<'a, Result<Option<Vec<Id>>, IdentityError>> {
        Box::pin(self.remove_passkey(account, credential_id))
    }
    fn passkey_owner<'a>(
        &'a self,
        credential_id: &'a [u8],
    ) -> BoxFuture<'a, Result<Option<Id>, IdentityError>> {
        Box::pin(self.passkey_owner(credential_id))
    }
    fn authenticator(
        &self,
        account: Id,
    ) -> BoxFuture<'_, Result<Option<AuthenticatorSeed>, IdentityError>> {
        Box::pin(self.authenticator(account))
    }
    fn confirm_authenticator_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        account: Id,
        sealed: &'a [u8],
        step: u64,
    ) -> BoxFuture<'a, Result<AuthenticatorChange, IdentityError>> {
        Box::pin(self.confirm_authenticator_for_command(
            command,
            fingerprint,
            account,
            sealed,
            step,
        ))
    }
    fn remove_authenticator_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        caller: Id,
        user: Id,
        sealed: Option<&'a [u8]>,
        step: Option<u64>,
    ) -> BoxFuture<'a, Result<AuthenticatorChange, IdentityError>> {
        Box::pin(self.remove_authenticator_for_command(
            command,
            fingerprint,
            caller,
            user,
            sealed,
            step,
        ))
    }
    fn confirmed_authenticators(
        &self,
    ) -> BoxFuture<'_, Result<std::collections::HashSet<Id>, IdentityError>> {
        Box::pin(self.confirmed_authenticators())
    }
    fn finish_sign_in<'a>(
        &'a self,
        account: Id,
        client: SessionClient,
        password_hash: &'a str,
        sealed: &'a [u8],
        step: u64,
    ) -> BoxFuture<'a, Result<String, IdentityError>> {
        Box::pin(self.finish_sign_in(account, client, password_hash, sealed, step))
    }
    fn delegated_account<'a>(
        &'a self,
        issuer: &'a str,
        subject: &'a str,
    ) -> BoxFuture<'a, Result<Option<Account>, IdentityError>> {
        Box::pin(self.delegated_account(issuer, subject))
    }
    fn delegated_accounts<'a>(
        &'a self,
        issuer: &'a str,
    ) -> BoxFuture<'a, Result<HashMap<String, Id>, IdentityError>> {
        Box::pin(self.delegated_accounts(issuer))
    }
    fn create_delegated_account<'a>(
        &'a self,
        issuer: &'a str,
        subject: &'a str,
        display_name: &'a str,
        role: Role,
    ) -> BoxFuture<'a, Result<Account, IdentityError>> {
        Box::pin(self.create_delegated_account(issuer, subject, display_name, role))
    }
    fn ensure_delegated_session<'a>(
        &'a self,
        account: Id,
        session: Id,
        token: &'a str,
        client: SessionClient,
    ) -> BoxFuture<'a, Result<(), IdentityError>> {
        Box::pin(self.ensure_delegated_session(account, session, token, client))
    }
    fn forget_session(&self, session: Id) -> BoxFuture<'_, Result<(), IdentityError>> {
        Box::pin(self.forget_session(session))
    }
    fn end_sessions_for_account(
        &self,
        account: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, IdentityError>> {
        Box::pin(self.end_sessions_for_account(account))
    }
    fn delegated_account_ids(&self) -> BoxFuture<'_, Result<Vec<Id>, IdentityError>> {
        Box::pin(self.delegated_account_ids())
    }
    fn delegated_subject(
        &self,
        account: Id,
    ) -> BoxFuture<'_, Result<Option<String>, IdentityError>> {
        Box::pin(self.delegated_subject(account))
    }
    fn begin_device_login<'a>(
        &'a self,
        source: &'a str,
        client: &'a str,
        token_hash: &'a [u8],
        poll_hash: &'a [u8],
    ) -> BoxFuture<'a, Result<DeviceLoginStart, IdentityError>> {
        Box::pin(self.begin_device_login(source, client, token_hash, poll_hash))
    }
    fn device_login<'a>(
        &'a self,
        device: &'a str,
        poll_secret: &'a str,
    ) -> BoxFuture<'a, Result<Option<DeviceLoginState>, IdentityError>> {
        Box::pin(self.device_login(device, poll_secret))
    }
    fn device_login_preview<'a>(
        &'a self,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<DeviceLoginPreview>, IdentityError>> {
        Box::pin(self.device_login_preview(code))
    }
    fn deny_device_login<'a>(
        &'a self,
        code: &'a str,
        command: Id,
    ) -> BoxFuture<'a, Result<(), IdentityError>> {
        Box::pin(self.deny_device_login(code, command))
    }
    fn device_denial_for_command<'a>(
        &'a self,
        command: Id,
        code: &'a str,
    ) -> BoxFuture<'a, Result<bool, IdentityError>> {
        Box::pin(self.device_denial_for_command(command, code))
    }
    fn approve_device_login<'a>(
        &'a self,
        code: &'a str,
        owner: Id,
        command: Id,
    ) -> BoxFuture<'a, Result<Account, IdentityError>> {
        Box::pin(self.approve_device_login(code, owner, command))
    }
    fn device_approval_for_command<'a>(
        &'a self,
        command: Id,
        code: &'a str,
        owner: Id,
    ) -> BoxFuture<'a, Result<Option<Account>, IdentityError>> {
        Box::pin(self.device_approval_for_command(command, code, owner))
    }
    fn device_login_by_command(
        &self,
        command: Id,
    ) -> BoxFuture<'_, Result<Option<Account>, IdentityError>> {
        Box::pin(self.device_login_by_command(command))
    }
    fn reserve_invitation<'a>(
        &'a self,
        secret: &'a str,
        account: Id,
    ) -> BoxFuture<'a, Result<bool, IdentityError>> {
        Box::pin(self.reserve_invitation(secret, account))
    }
    fn finalize_invitation(&self, account: Id) -> BoxFuture<'_, Result<(), IdentityError>> {
        Box::pin(self.finalize_invitation(account))
    }
    fn release_invitation(&self, account: Id) -> BoxFuture<'_, Result<(), IdentityError>> {
        Box::pin(self.release_invitation(account))
    }
    fn invitation_claims(&self) -> BoxFuture<'_, Result<Vec<Id>, IdentityError>> {
        Box::pin(self.invitation_claims())
    }
    fn create_invitation(
        &self,
        id: Id,
        created_by: Id,
    ) -> BoxFuture<'_, Result<(Invitation, Option<String>), IdentityError>> {
        Box::pin(self.create_invitation(id, created_by))
    }

    fn create_invitation_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        created_by: Id,
        administers: bool,
        label: &'a str,
    ) -> BoxFuture<'a, Result<InvitationCreated, IdentityError>> {
        Box::pin(self.create_invitation_for_command(
            command,
            fingerprint,
            created_by,
            administers,
            label,
        ))
    }
    fn invitations(&self) -> BoxFuture<'_, Result<Vec<Invitation>, IdentityError>> {
        Box::pin(self.invitations())
    }
    fn revoke_invitation(&self, invitation: Id) -> BoxFuture<'_, Result<bool, IdentityError>> {
        Box::pin(self.revoke_invitation(invitation))
    }
    fn revoke_invitation_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        created_by: Id,
        invitation: Id,
        administers: bool,
    ) -> BoxFuture<'a, Result<InvitationRevoked, IdentityError>> {
        Box::pin(self.revoke_invitation_for_command(
            command,
            fingerprint,
            created_by,
            invitation,
            administers,
        ))
    }
    fn pending_notices(&self) -> BoxFuture<'_, Result<Vec<InvitationNotice>, IdentityError>> {
        Box::pin(self.pending_notices())
    }
    fn clear_notice(&self, command: Id) -> BoxFuture<'_, Result<(), IdentityError>> {
        Box::pin(self.clear_notice(command))
    }
    fn begin_pairing<'a>(
        &'a self,
        machine: &'a str,
        workspace: &'a str,
        token: &'a str,
        poll_secret: &'a str,
    ) -> BoxFuture<'a, Result<PairingStart, IdentityError>> {
        Box::pin(self.begin_pairing(machine, workspace, token, poll_secret))
    }
    fn begin_pairing_from<'a>(
        &'a self,
        source: &'a str,
        machine: &'a str,
        workspace: &'a str,
        token: &'a str,
        poll_secret: &'a str,
    ) -> BoxFuture<'a, Result<PairingStart, IdentityError>> {
        Box::pin(self.begin_pairing_from(source, machine, workspace, token, poll_secret))
    }
    fn pairing<'a>(
        &'a self,
        device: &'a str,
        poll_secret: &'a str,
    ) -> BoxFuture<'a, Result<Option<PairingState>, IdentityError>> {
        Box::pin(self.pairing(device, poll_secret))
    }
    fn pairing_request<'a>(
        &'a self,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<PairingRequest>, IdentityError>> {
        Box::pin(self.pairing_request(code))
    }
    fn reserve_pairing<'a>(
        &'a self,
        code: &'a str,
        owner: Id,
        computer: Id,
    ) -> BoxFuture<'a, Result<bool, IdentityError>> {
        Box::pin(self.reserve_pairing(code, owner, computer))
    }
    fn finalize_pairing(
        &self,
        owner: Id,
        computer: Id,
    ) -> BoxFuture<'_, Result<bool, IdentityError>> {
        Box::pin(self.finalize_pairing(owner, computer))
    }
    fn release_pairing(
        &self,
        owner: Id,
        computer: Id,
    ) -> BoxFuture<'_, Result<bool, IdentityError>> {
        Box::pin(self.release_pairing(owner, computer))
    }

    fn pairing_claims(&self) -> BoxFuture<'_, Result<Vec<PairingClaim>, IdentityError>> {
        Box::pin(self.pairing_claims())
    }

    fn authenticate<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<Account>, IdentityError>> {
        Box::pin(self.authenticate(token))
    }
    fn authenticate_session<'a>(
        &'a self,
        token: &'a str,
    ) -> BoxFuture<'a, Result<Option<Authenticated>, IdentityError>> {
        Box::pin(self.authenticate_session(token))
    }
    fn live_session_ids(
        &self,
    ) -> BoxFuture<'_, Result<std::collections::HashSet<Id>, IdentityError>> {
        Box::pin(self.live_session_ids())
    }
    fn session_exists(
        &self,
        account: Id,
        session: Id,
    ) -> BoxFuture<'_, Result<bool, IdentityError>> {
        Box::pin(self.session_exists(account, session))
    }
    fn session_is_live(
        &self,
        account: Id,
        session: Id,
    ) -> BoxFuture<'_, Result<bool, IdentityError>> {
        Box::pin(self.session_is_live(account, session))
    }
    fn sessions(&self, account: Id) -> BoxFuture<'_, Result<Vec<Session>, IdentityError>> {
        Box::pin(self.sessions(account))
    }
    fn end_session(&self, account: Id, session: Id) -> BoxFuture<'_, Result<bool, IdentityError>> {
        Box::pin(self.end_session(account, session))
    }
    fn end_all_sessions(
        &self,
        account: Id,
        caller: Id,
    ) -> BoxFuture<'_, Result<Vec<Id>, IdentityError>> {
        Box::pin(self.end_all_sessions(account, caller))
    }
    fn revoke_session_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        account: Id,
        caller: Id,
        session: Id,
    ) -> BoxFuture<'a, Result<Value, IdentityError>> {
        Box::pin(self.revoke_session_for_command(command, fingerprint, account, caller, session))
    }
    fn revoke_all_sessions_for_command<'a>(
        &'a self,
        command: Id,
        fingerprint: &'a str,
        account: Id,
        caller: Id,
    ) -> BoxFuture<'a, Result<Value, IdentityError>> {
        Box::pin(self.revoke_all_sessions_for_command(command, fingerprint, account, caller))
    }
    fn issue_session(
        &self,
        account: Id,
        client: SessionClient,
    ) -> BoxFuture<'_, Result<(String, Session), IdentityError>> {
        Box::pin(self.issue_session(account, client))
    }
}

impl IdentityBackendInternal for PostgresIdentity {
    #[cfg(feature = "test-support")]
    fn add_account_for_test<'a>(
        &'a self,
        display_name: &'a str,
        password: &'a str,
    ) -> BoxFuture<'a, Result<Account, IdentityError>> {
        Box::pin(self.add_account_for_test(display_name, password))
    }

    #[cfg(feature = "test-support")]
    fn passkey_views_at(
        &self,
        account: Id,
        current_session: Id,
        now: i64,
    ) -> BoxFuture<'_, Result<Vec<PasskeyView>, IdentityError>> {
        Box::pin(self.passkey_views_at(account, current_session, now))
    }

    #[cfg(feature = "test-support")]
    fn create_invitation_at<'a>(
        &'a self,
        id: Id,
        created_at: i64,
        created_by: Id,
        label: &'a str,
    ) -> BoxFuture<'a, Result<(Invitation, Option<String>), IdentityError>> {
        Box::pin(self.create_invitation_at(id, created_at, created_by, label))
    }

    #[cfg(feature = "test-support")]
    fn expire_pairing_for_test(
        &self,
        owner: Id,
        computer: Id,
    ) -> BoxFuture<'_, Result<(), IdentityError>> {
        Box::pin(self.expire_pairing_for_test(owner, computer))
    }

    #[cfg(feature = "test-support")]
    fn begin_pairing_at<'a>(
        &'a self,
        now: i64,
        source: &'a str,
        machine: &'a str,
        workspace: &'a str,
        token: &'a str,
        poll_secret: &'a str,
    ) -> BoxFuture<'a, Result<PairingStart, IdentityError>> {
        Box::pin(self.begin_pairing_at(now, source, machine, workspace, token, poll_secret))
    }

    #[cfg(feature = "test-support")]
    fn pairing_at<'a>(
        &'a self,
        now: i64,
        device: &'a str,
        poll_secret: &'a str,
    ) -> BoxFuture<'a, Result<Option<PairingState>, IdentityError>> {
        Box::pin(self.pairing_at(now, device, poll_secret))
    }

    #[cfg(feature = "test-support")]
    fn pairing_request_at<'a>(
        &'a self,
        now: i64,
        code: &'a str,
    ) -> BoxFuture<'a, Result<Option<PairingRequest>, IdentityError>> {
        Box::pin(self.pairing_request_at(now, code))
    }

    #[cfg(feature = "test-support")]
    fn reserve_pairing_at<'a>(
        &'a self,
        now: i64,
        code: &'a str,
        owner: Id,
        computer: Id,
    ) -> BoxFuture<'a, Result<bool, IdentityError>> {
        Box::pin(self.reserve_pairing_at(now, code, owner, computer))
    }
}
