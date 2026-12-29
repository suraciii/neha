//! Space-local Membership projections, paired Computers, and local tickets.
//!
//! Accounts, credentials, and Sessions belong to the Control Plane. The Space
//! database keeps only the Account-to-Subject mapping and roles the Record
//! needs, plus Computer pairing and ticket state; this module owns every SQL
//! statement for those tables on SQLite and PostgreSQL.

use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use neha::id::Id;
use neha::identity::IdentityError;
use neha::time::Timestamp;
use sha2::{Digest, Sha256};
use sqlx::Connection as _;
use sqlx::sqlite::{
    SqliteConnectOptions, SqliteConnection, SqliteJournalMode, SqlitePool, SqlitePoolOptions,
    SqliteSynchronous,
};

use crate::db::{DbRead, DbTx};
use crate::schema;
use crate::store::{SqliteDurability, StoreDbPath};

#[cfg(feature = "postgres")]
use crate::postgres::lease::SpaceLease;
#[cfg(feature = "postgres")]
use crate::store::SqlError;

pub(crate) mod account;
pub(crate) mod delegated;
pub(crate) mod pairing;

pub use pairing::{MAX_CODE_TRIES, PairingClaim, PairingRequest, PairingStart, PairingState};

/// Maps a SQL backend failure into the pure identity error.
pub(crate) fn database<E: std::fmt::Display>(error: E) -> IdentityError {
    IdentityError::Database(error.to_string())
}

/// One claimed local ticket and the User it admits.
pub type LocalTicketClaim = (Id, [u8; 32]);

/// The most unused local tickets one Owner may hold at once.
pub const MAX_LOCAL_TICKETS_PER_OWNER: i64 = 8;

/// The bytes of a random pairing device identifier.
const DEVICE_BYTES: usize = 16;

enum IdentityPool {
    Sqlite(SqlitePool),
    #[cfg(feature = "postgres")]
    Postgres {
        pool: crate::db::PgPool,
        space_id: Id,
        lease: Option<SpaceLease>,
    },
}

/// The Space's Membership projections and paired Computers.
pub struct Identity {
    pool: IdentityPool,
}

impl Identity {
    /// Opens Identity access with the Record's exact writer lease.
    #[cfg(feature = "postgres")]
    pub async fn open_postgres_fenced(
        pool: crate::db::PgPool,
        space_id: Id,
        lease: SpaceLease,
    ) -> Result<Self, IdentityError> {
        Ok(Self {
            pool: IdentityPool::Postgres {
                pool,
                space_id,
                lease: Some(lease),
            },
        })
    }

    /// Opens read-only PostgreSQL Identity access without taking a writer lease.
    #[cfg(feature = "postgres")]
    pub fn open_postgres_read_only(pool: crate::db::PgPool, space_id: Id) -> Self {
        Self {
            pool: IdentityPool::Postgres {
                pool,
                space_id,
                lease: None,
            },
        }
    }

    fn connect_options(db_path: &Path, durability: SqliteDurability) -> SqliteConnectOptions {
        let synchronous = match durability {
            SqliteDurability::Durable => SqliteSynchronous::Normal,
            #[cfg(any(test, feature = "test-support"))]
            SqliteDurability::Fast => SqliteSynchronous::Off,
        };
        SqliteConnectOptions::new()
            .filename(db_path)
            .create_if_missing(true)
            .journal_mode(SqliteJournalMode::Wal)
            .synchronous(synchronous)
            // Pairing writes are short transactions, but two of them can meet
            // on the writer lock (a claim, a reconciliation, two machines
            // starting at once). Wait for the other side like the record store
            // does instead of surfacing SQLITE_BUSY as a 500.
            .busy_timeout(Duration::from_secs(5))
    }

    async fn connect_and_migrate(
        db_path: &Path,
        durability: SqliteDurability,
    ) -> Result<SqliteConnection, IdentityError> {
        let mut connection =
            SqliteConnection::connect_with(&Self::connect_options(db_path, durability))
                .await
                .map_err(crate::identity::database)?;
        if !schema::verify_current_reader(&mut connection).await? {
            schema::migrate(&mut connection).await?;
        }
        Ok(connection)
    }

    #[cfg(any(test, feature = "test-support"))]
    async fn connect_from_template(
        db_path: &Path,
        durability: SqliteDurability,
    ) -> Result<SqliteConnection, IdentityError> {
        let mut connection =
            SqliteConnection::connect_with(&Self::connect_options(db_path, durability))
                .await
                .map_err(crate::identity::database)?;
        crate::schema::sqlite_template::verify_copy(&mut connection).await?;
        Ok(connection)
    }

    /// Opens the Membership and pairing tables at a Space database path with
    /// durable WAL sync.
    pub async fn open(path: impl StoreDbPath) -> Result<Self, IdentityError> {
        Self::open_with_durability(path, SqliteDurability::Durable).await
    }

    /// Opens the Membership and pairing tables in a disposable test database
    /// with fast synchronous mode (`PRAGMA synchronous = OFF`).
    #[cfg(any(test, feature = "test-support"))]
    pub async fn open_fast_for_test(path: impl StoreDbPath) -> Result<Self, IdentityError> {
        Self::open_with_durability(path, SqliteDurability::Fast).await
    }

    /// Opens the Membership and pairing tables in a home with explicit SQLite
    /// crash-durability settings.
    pub async fn open_with_durability(
        path: impl StoreDbPath,
        durability: SqliteDurability,
    ) -> Result<Self, IdentityError> {
        let db_path = path.store_db_path();
        let db_path = db_path.as_ref();
        // Test fixtures start from a pre-migrated template when one is
        // available; a damaged copy falls back to the real cold migration.
        #[cfg(any(test, feature = "test-support"))]
        let used_template = if db_path.exists() {
            false
        } else {
            crate::schema::sqlite_template::copy_to(db_path).await
        };
        #[cfg(any(test, feature = "test-support"))]
        let connection = if used_template {
            match Self::connect_from_template(db_path, durability).await {
                Ok(connection) => connection,
                Err(_) => {
                    crate::schema::sqlite_template::remove_database_files(db_path);
                    Self::connect_and_migrate(db_path, durability).await?
                }
            }
        } else {
            Self::connect_and_migrate(db_path, durability).await?
        };
        #[cfg(not(any(test, feature = "test-support")))]
        let connection = Self::connect_and_migrate(db_path, durability).await?;
        drop(connection);

        let options = Self::connect_options(db_path, durability);
        let pool = SqlitePoolOptions::new()
            .max_connections(2)
            .connect_with(options)
            .await
            .map_err(crate::identity::database)?;

        Ok(Self {
            pool: IdentityPool::Sqlite(pool),
        })
    }

    /// Returns a read-only clone of this Identity handle suitable for
    /// background subject lookups (`SubjectResolver`) without holding a writer
    /// lease.
    #[must_use]
    pub fn read_only_clone(&self) -> Self {
        match &self.pool {
            IdentityPool::Sqlite(pool) => Self {
                pool: IdentityPool::Sqlite(pool.clone()),
            },
            #[cfg(feature = "postgres")]
            IdentityPool::Postgres { pool, space_id, .. } => Self {
                pool: IdentityPool::Postgres {
                    pool: pool.clone(),
                    space_id: *space_id,
                    lease: None,
                },
            },
        }
    }

    /// Returns a shared `SubjectResolver` backed by a read-only clone of this
    /// Identity handle.
    #[must_use]
    pub fn subject_resolver(&self) -> std::sync::Arc<dyn neha_record::billing::SubjectResolver> {
        std::sync::Arc::new(self.read_only_clone())
    }

    pub(super) async fn begin_read(&self) -> Result<DbRead, IdentityError> {
        match &self.pool {
            IdentityPool::Sqlite(pool) => Ok(DbRead::acquire_sqlite(pool)
                .await
                .map_err(crate::identity::database)?),
            #[cfg(feature = "postgres")]
            IdentityPool::Postgres { pool, space_id, .. } => {
                Ok(DbRead::begin_space_postgres(pool, *space_id)
                    .await
                    .map_err(crate::identity::database)?)
            }
        }
    }

    pub(super) async fn begin_write(&self) -> Result<DbTx, IdentityError> {
        match &self.pool {
            IdentityPool::Sqlite(pool) => Ok(DbTx::begin_sqlite_immediate(pool)
                .await
                .map_err(crate::identity::database)?),
            #[cfg(feature = "postgres")]
            IdentityPool::Postgres {
                pool,
                space_id,
                lease,
            } => {
                let lease = lease.as_ref().ok_or(IdentityError::Fenced)?;
                crate::db::begin_space_fenced(pool, *space_id, lease)
                    .await
                    .map_err(identity_lease_error)
            }
        }
    }

    pub(super) fn space_id_string(&self) -> Option<String> {
        match &self.pool {
            IdentityPool::Sqlite(_) => None,
            #[cfg(feature = "postgres")]
            IdentityPool::Postgres { space_id, .. } => Some(space_id.to_string()),
        }
    }

    /// Forgets every local ticket.
    ///
    /// A local ticket is bound to one start of the Space, so a new start
    /// forgets whatever a previous one left before it issues its own.
    pub async fn clear_local_tickets(&self) -> Result<(), IdentityError> {
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("DELETE FROM computer_tickets").where_space_only();
            exec.execute(q).await.map_err(crate::identity::database)?;
        }
        tx.commit().await.map_err(crate::identity::database)?;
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
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let now = now();
            let expires_at = now.saturating_add(i64::try_from(ttl.as_micros()).unwrap_or(i64::MAX));

            let mut sweep = exec.sql();
            sweep
                .push("DELETE FROM computer_tickets WHERE ")
                .where_space()
                .push("expires_at <= ")
                .bind(now);
            exec.execute(sweep)
                .await
                .map_err(crate::identity::database)?;

            let mut count_q = exec.sql();
            count_q
                .push("SELECT COUNT(*) FROM computer_tickets WHERE ")
                .where_space()
                .push("owner = ")
                .bind(&owner_bytes);
            let held = exec
                .fetch_i64(count_q)
                .await
                .map_err(crate::identity::database)?;
            if held >= MAX_LOCAL_TICKETS_PER_OWNER {
                let excess = held - (MAX_LOCAL_TICKETS_PER_OWNER - 1);
                let mut evict = exec.sql();
                evict
                    .push("DELETE FROM computer_tickets WHERE ")
                    .where_space()
                    .push("ticket_hash IN (SELECT ticket_hash FROM computer_tickets WHERE ")
                    .where_space()
                    .push("owner = ")
                    .bind(&owner_bytes);
                if exec.dialect().is_postgres() {
                    evict.push(" ORDER BY created_at ASC, ticket_hash ASC LIMIT ");
                } else {
                    evict.push(" ORDER BY created_at ASC, rowid ASC LIMIT ");
                }
                evict.bind(excess).push(")");
                exec.execute(evict)
                    .await
                    .map_err(crate::identity::database)?;
            }

            let mut insert = exec.sql();
            insert
                .insert("computer_tickets")
                .col("ticket_hash", &ticket_hash)
                .col("owner", &owner_bytes)
                .col("created_at", now)
                .col("expires_at", expires_at)
                .finish();
            exec.execute(insert)
                .await
                .map_err(crate::identity::database)?;
        }
        tx.commit().await.map_err(crate::identity::database)?;
        Ok(ticket_hash)
    }

    /// Claims a local ticket, returning its owner and digest once.
    ///
    /// An unknown, expired, or already claimed ticket gives `None`. Expired
    /// rows are dropped in the same write transaction, so the delete and the
    /// expiry check cannot race another pairing.
    pub async fn claim_local_ticket(
        &self,
        ticket: &str,
    ) -> Result<Option<LocalTicketClaim>, IdentityError> {
        let ticket_hash = digest(ticket);
        let now = now();
        let mut tx = self.begin_write().await?;
        let claim = {
            let mut exec = tx.exec();
            let mut sweep = exec.sql();
            sweep
                .push("DELETE FROM computer_tickets WHERE ")
                .where_space()
                .push("expires_at <= ")
                .bind(now);
            exec.execute(sweep)
                .await
                .map_err(crate::identity::database)?;

            let mut select = exec.sql();
            select
                .push("SELECT owner FROM computer_tickets WHERE ")
                .where_space()
                .push("ticket_hash = ")
                .bind(&ticket_hash);
            let Some(owner) = exec
                .fetch_opt_bytes(select)
                .await
                .map_err(crate::identity::database)?
            else {
                tx.commit().await.map_err(crate::identity::database)?;
                return Ok(None);
            };
            let owner = String::from_utf8(owner).map_err(|_| IdentityError::Corrupt)?;

            let mut delete = exec.sql();
            delete
                .push("DELETE FROM computer_tickets WHERE ")
                .where_space()
                .push("ticket_hash = ")
                .bind(&ticket_hash);
            if exec
                .execute(delete)
                .await
                .map_err(crate::identity::database)?
                != 1
            {
                tx.commit().await.map_err(crate::identity::database)?;
                return Ok(None);
            }
            let owner = owner.parse::<Id>().map_err(|_| IdentityError::Corrupt)?;
            Some((owner, ticket_hash))
        };
        tx.commit().await.map_err(crate::identity::database)?;
        Ok(claim)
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
        let recorded: HashSet<String> = recorded.iter().map(ToString::to_string).collect();
        let mut tx = self.begin_write().await?;
        let removed = {
            let mut exec = tx.exec();
            let mut select = exec.sql();
            select
                .push("SELECT DISTINCT computer_id FROM computer_tokens")
                .where_space_only();
            let rows = exec
                .fetch_all(select)
                .await
                .map_err(crate::identity::database)?;
            let mut removed = 0;
            for row in rows {
                let computer = row.col_str(0).map_err(crate::identity::database)?;
                if !recorded.contains(&computer) {
                    let mut delete = exec.sql();
                    delete
                        .push("DELETE FROM computer_tokens WHERE ")
                        .where_space()
                        .push("computer_id = ")
                        .bind(computer.as_str());
                    removed +=
                        exec.execute(delete)
                            .await
                            .map_err(crate::identity::database)? as usize;
                }
            }
            removed
        };
        tx.commit().await.map_err(crate::identity::database)?;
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
        let token_hash = digest(credential);
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.insert("computer_tokens")
                .col("token_hash", &token_hash)
                .col("computer_id", computer)
                .col("created_at", now())
                .col("finalized", 1_i64)
                .finish();
            exec.execute(q).await.map_err(crate::identity::database)?;
        }
        tx.commit().await.map_err(crate::identity::database)?;
        Ok(())
    }

    /// Replaces a Local Computer's pairing token when this machine pairs it
    /// again.
    ///
    /// A default Local Computer is recorded before any daemon pairs it, so the
    /// first successful ticket resumes that same Computer and keeps the Bots
    /// already living on it. Revoking first also retires the old token and any
    /// pairing code that could restore it; the new token lands in the same
    /// transaction, so no daemon can authenticate with either credential
    /// between the two steps.
    pub async fn replace_computer_token(
        &self,
        computer: Id,
        credential: &str,
    ) -> Result<(), IdentityError> {
        self.retire_computer_tokens(computer, Some(credential))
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
        let token_hash = digest(credential);
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.insert("computer_tokens")
                .col("token_hash", &token_hash)
                .col("computer_id", computer)
                .col("created_at", now())
                .col("finalized", 1_i64)
                .finish()
                .on_conflict_do_nothing();
            exec.execute(q).await.map_err(crate::identity::database)?;
        }
        tx.commit().await.map_err(crate::identity::database)?;
        Ok(())
    }

    /// Forgets a Computer token whose Computer could not be recorded.
    pub async fn forget_computer_token(&self, credential: &str) -> Result<(), IdentityError> {
        let token_hash = digest(credential);
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("DELETE FROM computer_tokens WHERE ")
                .where_space()
                .push("token_hash = ")
                .bind(&token_hash);
            exec.execute(q).await.map_err(crate::identity::database)?;
        }
        tx.commit().await.map_err(crate::identity::database)?;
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
        self.retire_computer_tokens(computer, None).await
    }

    /// Retires a Computer's token and pairing rows, optionally recording the
    /// replacement credential in the same transaction.
    async fn retire_computer_tokens(
        &self,
        computer: Id,
        replacement: Option<&str>,
    ) -> Result<bool, IdentityError> {
        let computer_str = computer.to_string();
        let mut tx = self.begin_write().await?;
        let removed_token = {
            let mut exec = tx.exec();
            let mut hashes_q = exec.sql();
            hashes_q
                .push("SELECT token_hash FROM computer_tokens WHERE ")
                .where_space()
                .push("computer_id = ")
                .bind(computer_str.as_str());
            let hash_rows = exec
                .fetch_all(hashes_q)
                .await
                .map_err(crate::identity::database)?;
            let mut hashes = Vec::with_capacity(hash_rows.len());
            for row in hash_rows {
                hashes.push(row.col_bytes(0).map_err(crate::identity::database)?);
            }

            let mut del_tokens = exec.sql();
            del_tokens
                .push("DELETE FROM computer_tokens WHERE ")
                .where_space()
                .push("computer_id = ")
                .bind(computer_str.as_str());
            let removed_token = exec
                .execute(del_tokens)
                .await
                .map_err(crate::identity::database)?
                > 0;

            let mut del_codes = exec.sql();
            del_codes
                .push("DELETE FROM computer_codes WHERE ")
                .where_space()
                .push("computer = ")
                .bind(computer_str.as_str());
            exec.execute(del_codes)
                .await
                .map_err(crate::identity::database)?;

            // A pairing started by the same machine but not approved yet
            // holds the same token hash; approving it after the revoke would
            // mint a fresh token the old daemon could use. Forget it too.
            for hash in hashes {
                let mut del_hash = exec.sql();
                del_hash
                    .push("DELETE FROM computer_codes WHERE ")
                    .where_space()
                    .push("token_hash = ")
                    .bind(&hash);
                exec.execute(del_hash)
                    .await
                    .map_err(crate::identity::database)?;
            }

            if let Some(credential) = replacement {
                let token_hash = digest(credential);
                let mut insert = exec.sql();
                insert
                    .insert("computer_tokens")
                    .col("token_hash", &token_hash)
                    .col("computer_id", computer)
                    .col("created_at", now())
                    .col("finalized", 1_i64)
                    .finish();
                exec.execute(insert)
                    .await
                    .map_err(crate::identity::database)?;
            }
            removed_token
        };
        tx.commit().await.map_err(crate::identity::database)?;
        Ok(removed_token)
    }

    /// Returns the Computer a machine token belongs to.
    pub async fn authenticate_computer(&self, token: &str) -> Result<Option<Id>, IdentityError> {
        let token_hash = digest(token);
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT computer_id FROM computer_tokens WHERE ")
            .where_space()
            .push("token_hash = ")
            .bind(&token_hash)
            .push(" AND finalized = 1");
        exec.fetch_opt_str(q)
            .await
            .map_err(crate::identity::database)?
            .map(|computer| computer.parse().map_err(|_| IdentityError::Corrupt))
            .transpose()
    }
}

#[cfg(feature = "postgres")]
fn identity_lease_error(error: SqlError) -> IdentityError {
    match error {
        SqlError::AlreadyOwned => IdentityError::Fenced,
        SqlError::Database(error) => IdentityError::Database(error.to_string()),
        _ => IdentityError::Corrupt,
    }
}

/// Hashes one token or pairing code the way the identity tables store it.
pub fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

pub(crate) fn now() -> i64 {
    Timestamp::now().as_microseconds()
}

/// What the integration tests need from inside this module.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    use neha::id::Id;

    use neha::identity::IdentityError;

    use crate::identity::{Identity, IdentityPool, PairingStart};

    /// The characters a pairing code is drawn from.
    pub const CODE_ALPHABET: &[u8] = neha::identity::CODE_ALPHABET;

    /// Hashes a token the way the identity store does.
    pub fn digest(token: &str) -> [u8; 32] {
        super::digest(token)
    }

    /// The connection pool an identity test queries directly.
    pub fn pool(identity: &Identity) -> &sqlx::SqlitePool {
        match &identity.pool {
            IdentityPool::Sqlite(pool) => pool,
            #[cfg(feature = "postgres")]
            IdentityPool::Postgres { .. } => panic!("the SQLite Identity backend"),
        }
    }

    impl Identity {
        /// Closes the SQLite pool so tests can exercise degraded storage paths.
        ///
        /// A PostgreSQL Identity shares the deployment's business pool, so
        /// this leaves that pool untouched.
        pub async fn close_for_test(&self) {
            match &self.pool {
                IdentityPool::Sqlite(pool) => pool.close().await,
                #[cfg(feature = "postgres")]
                IdentityPool::Postgres { .. } => {}
            }
        }

        /// Finds a projected Membership by display name for test fixtures.
        pub async fn test_account_by_name(
            &self,
            display_name: &str,
        ) -> Result<Option<neha::identity::Account>, IdentityError> {
            for (subject, _) in self.delegated_accounts("neha-host").await? {
                if let Some(account) = self.delegated_account("neha-host", &subject).await?
                    && account.display_name == display_name
                {
                    return Ok(Some(account));
                }
            }
            Ok(None)
        }

        /// Moves a claim past its expiry, for tests that exercise recovery.
        pub async fn test_expire_pairing_for_test(
            &self,
            owner: Id,
            computer: Id,
        ) -> Result<(), IdentityError> {
            self.expire_pairing_for_test(owner, computer).await
        }

        /// Starts a pairing at an explicit instant.
        pub async fn test_begin_pairing_at(
            &self,
            now: i64,
            machine: &str,
            workspace: &str,
            token: &str,
            poll_secret: &str,
        ) -> Result<PairingStart, IdentityError> {
            self.begin_pairing_at(now, "", machine, workspace, token, poll_secret)
                .await
        }

        /// Starts one pairing from one source at an explicit instant.
        pub async fn test_begin_pairing_from_at(
            &self,
            now: i64,
            source: &str,
            machine: &str,
            workspace: &str,
            token: &str,
            poll_secret: &str,
        ) -> Result<PairingStart, IdentityError> {
            self.begin_pairing_at(now, source, machine, workspace, token, poll_secret)
                .await
        }

        /// Answers one pairing request at an explicit instant.
        pub async fn test_pairing_request_at(
            &self,
            now: i64,
            code: &str,
        ) -> Result<Option<crate::identity::PairingRequest>, IdentityError> {
            self.pairing_request_at(now, code).await
        }

        /// Returns the state a machine polls for at an explicit instant.
        pub async fn test_pairing_at(
            &self,
            now: i64,
            device: &str,
            poll_secret: &str,
        ) -> Result<Option<crate::identity::PairingState>, IdentityError> {
            self.pairing_at(now, device, poll_secret).await
        }

        /// Reserves a pairing claim at an explicit instant.
        pub async fn test_reserve_pairing_at(
            &self,
            now: i64,
            code: &str,
            owner: Id,
            computer: Id,
        ) -> Result<bool, IdentityError> {
            self.reserve_pairing_at(now, code, owner, computer).await
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::schema::{SCHEMA_VERSION, SchemaError};

    #[tokio::test]
    async fn identity_open_refuses_a_newer_min_reader_version_at_current_schema() {
        let directory = tempfile::TempDir::new().unwrap();
        let db_path = directory.path().join("identity.sqlite3");
        let _initial = Identity::open(&db_path).await.unwrap();

        let mut connection = SqliteConnection::connect_with(&Identity::connect_options(
            &db_path,
            SqliteDurability::Fast,
        ))
        .await
        .unwrap();
        sqlx::query("UPDATE meta SET value = ? WHERE key = 'min_reader_version'")
            .bind((SCHEMA_VERSION + 1).to_string())
            .execute(&mut connection)
            .await
            .unwrap();
        connection.close().await.unwrap();

        let error = match Identity::open(&db_path).await {
            Ok(_) => panic!("Identity::open must refuse a newer min_reader_version"),
            Err(error) => error,
        };
        assert!(
            matches!(
                error,
                IdentityError::Schema(SchemaError::ReaderTooNew {
                    found,
                    supported,
                }) if found == SCHEMA_VERSION + 1 && supported == SCHEMA_VERSION
            ),
            "expected ReaderTooNew, got {error:?}"
        );
    }

    #[tokio::test]
    async fn identity_open_defaults_to_durable_and_fast_uses_synchronous_off() {
        let directory = tempfile::tempdir().unwrap();
        let durable_path = directory.path().join("durable.sqlite3");
        let durable = Identity::open(&durable_path).await.unwrap();
        let IdentityPool::Sqlite(durable_pool) = &durable.pool else {
            panic!("expected SQLite identity pool");
        };
        let durable_sync: i64 = sqlx::query_scalar("PRAGMA synchronous")
            .fetch_one(durable_pool)
            .await
            .unwrap();
        assert_eq!(durable_sync, 1, "Durable open must set synchronous=NORMAL");

        let fast_path = directory.path().join("fast.sqlite3");
        let fast = Identity::open_fast_for_test(&fast_path).await.unwrap();
        let IdentityPool::Sqlite(fast_pool) = &fast.pool else {
            panic!("expected SQLite identity pool");
        };
        let fast_sync: i64 = sqlx::query_scalar("PRAGMA synchronous")
            .fetch_one(fast_pool)
            .await
            .unwrap();
        assert_eq!(fast_sync, 0, "Fast open must set synchronous=OFF");
    }
}
