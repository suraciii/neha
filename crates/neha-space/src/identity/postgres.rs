//! PostgreSQL implementation of the Identity storage seam.

use std::collections::HashMap;
use std::time::Duration;

use futures_util::future::BoxFuture;
use neha::id::Id;
use neha::role::Role;
use sqlx::PgPool;
use sqlx::postgres::{PgConnection, PgQueryResult};
use tokio::sync::OwnedSemaphorePermit;

use crate::postgres::lease::SpaceLease;
use crate::postgres::{PgQuery, space_query, space_query_scalar};
use crate::store::StoreError;

use super::{
    Account, IdentityBackend, IdentityBackendInternal, IdentityError, LocalTicketClaim,
    MAX_LOCAL_TICKETS_PER_OWNER, PairingClaim, PairingRequest, PairingStart, PairingState, digest,
    now,
};

pub(crate) mod account;
pub(crate) mod delegated;
pub(crate) mod pairing;

use account::account_from_row;

/// The PostgreSQL Identity backend.
pub(crate) struct PostgresIdentity {
    pool: PgPool,
    space_id: Id,
    lease: Option<SpaceLease>,
}

impl PostgresIdentity {
    /// Opens Identity access with the exact lease acquired by this Space.
    pub async fn open_postgres_fenced(
        pool: PgPool,
        space_id: Id,
        lease: SpaceLease,
    ) -> Result<Self, IdentityError> {
        Ok(Self {
            pool,
            space_id,
            lease: Some(lease),
        })
    }

    /// Opens read-only Identity access without taking a writer lease.
    pub fn open_read_only(pool: PgPool, space_id: Id) -> Self {
        Self {
            pool,
            space_id,
            lease: None,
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
        if let Some(lease) = &self.lease {
            lease.assert_live().map_err(identity_lease_error)?;
        }
        let permit = crate::postgres::space_semaphore(self.space_id)
            .clone()
            .acquire_owned()
            .await
            .map_err(|_| IdentityError::Corrupt)?;
        let mut transaction = self.pool.begin().await?;
        let lease = self.lease.as_ref().ok_or(IdentityError::Fenced)?;
        lease
            .assert_owner(&mut transaction)
            .await
            .map_err(identity_lease_error)?;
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
}

fn identity_lease_error(error: StoreError) -> IdentityError {
    match error {
        StoreError::AlreadyOwned => IdentityError::Fenced,
        StoreError::Database(error) => IdentityError::Database(error),
        _ => IdentityError::Corrupt,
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

    fn owner_account(&self) -> BoxFuture<'_, Result<Option<Account>, IdentityError>> {
        Box::pin(self.owner_account())
    }

    fn account_ids(&self) -> BoxFuture<'_, Result<Vec<Id>, IdentityError>> {
        Box::pin(self.account_ids())
    }

    fn account_roles(&self) -> BoxFuture<'_, Result<HashMap<Id, Role>, IdentityError>> {
        Box::pin(self.account_roles())
    }

    fn forget_delegated_account(&self, account: Id) -> BoxFuture<'_, Result<(), IdentityError>> {
        Box::pin(self.forget_delegated_account(account))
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

    fn delegated_account_ids(&self) -> BoxFuture<'_, Result<Vec<Id>, IdentityError>> {
        Box::pin(self.delegated_account_ids())
    }

    fn delegated_subject(
        &self,
        account: Id,
    ) -> BoxFuture<'_, Result<Option<String>, IdentityError>> {
        Box::pin(self.delegated_subject(account))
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
}

impl IdentityBackendInternal for PostgresIdentity {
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
