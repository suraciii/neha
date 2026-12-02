//! Accounts, passwords, paired Computers, and device tokens.
//!
//! The first User joins with the Space's invitation and becomes its Space
//! Owner; an invitation admits one later User as a Member.
//! A password is stored as an Argon2id hash, and a device token is stored only
//! as its SHA-256 digest.
//!
//! A real Computer pairs by showing a code: the machine keeps its token and
//! polling secret, the User enters the code, and the Space stores only their
//! digests.

use serde::Serialize;
use serde_json::Value;

use std::time::Duration;
use ts_rs::TS;

use argon2::Argon2;
use argon2::password_hash::rand_core::OsRng;
use argon2::password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString};
use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::role::Role;
use neha::time::Timestamp;
use rand::{Rng as _, RngExt as _};
use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Connection, Row, SqlitePool};
use subtle::ConstantTimeEq;
use thiserror::Error;

use crate::home::Home;
use crate::schema;

/// The shortest password a Space accepts.
pub const MIN_PASSWORD_BYTES: usize = 8;

/// The longest display name a Space accepts.
pub const MAX_DISPLAY_NAME_CHARS: usize = 64;

/// How long a pairing code stays valid, in seconds.
pub const PAIRING_TTL_SECS: i64 = 900;

/// How many tries a pairing code allows before it is void.
pub const MAX_CODE_TRIES: i64 = 5;

/// How many pairings may wait for a User at once.
///
/// A machine whose code nobody entered holds a slot until the code expires.
/// A source that fills the cap is refused rather than evicting another
/// source's waiting pairing, so one caller cannot lock a User out.
pub const MAX_PENDING_PAIRINGS: i64 = 16;

/// How many pairings one source address may wait with at once.
///
/// Starting is unauthenticated, so one machine must not fill the global
/// queue. A refused start tells the caller to try later.
pub const MAX_PENDING_PER_SOURCE: i64 = 2;

/// How many passkeys one account may hold. A sign-in reads all of them, so
/// the list stays short enough to read in one request.
pub const MAX_PASSKEYS: usize = 10;

/// The time between two pairing polls a machine should observe.
pub const PAIRING_POLL_SECS: u64 = 2;

/// The most unused local tickets one owner may hold at once.
///
/// Issuing past the cap drops the oldest, so a caller that keeps asking for
/// tickets cannot make the table grow without bound.
pub const MAX_LOCAL_TICKETS_PER_OWNER: i64 = 8;

/// How long an invitation link stays usable, in seconds.
pub const INVITATION_TTL_SECS: i64 = 7 * 24 * 60 * 60;

/// The longest label an invitation accepts.
pub const MAX_INVITATION_LABEL_CHARS: usize = 64;

/// The bytes of random device identifier a pairing starts with.
const DEVICE_BYTES: usize = 16;

/// The characters of a pairing code.
const CODE_CHARS: usize = 8;

/// Base32 without the characters that look alike: `I` and `O`, `0` and `1`.
///
/// Eight characters from the 32 remaining ones carry 40 bits.
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKLMNPQRSTUVWXYZ23456789";

/// A person who can sign in to the Space.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, TS)]
#[ts(export_to = "identity.ts")]
pub struct Account {
    /// The account identifier.
    pub id: Id,
    /// The name the person signs in with.
    pub display_name: String,
    /// Whether the account administers the Space: its Owner or an Admin.
    ///
    /// Kept beside `role` because the wire type existed before roles did and
    /// older clients read it.
    pub is_admin: bool,
    /// The role the account holds in this Space.
    pub role: neha::role::Role,
}

impl Account {
    /// Returns whether this account administers the Space.
    #[must_use]
    pub const fn administers(&self) -> bool {
        self.role.administers()
    }

    /// Returns whether this account owns the Space.
    #[must_use]
    pub const fn owns(&self) -> bool {
        self.role.owns()
    }
}

/// What a Space tells a machine when pairing starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingStart {
    /// The device identifier the machine polls with.
    pub device: String,
    /// The code the User enters.
    pub code: String,
}

/// What a machine learns when it polls its pairing.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PairingState {
    /// No User has approved the machine yet.
    Pending,
    /// The Space bonded the machine to a Computer.
    Approved {
        /// The Computer the machine now controls.
        computer: Id,
    },
}

/// What a CLI learns when a device login starts.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DeviceLoginStart {
    /// The device identifier the CLI polls with.
    pub device: String,
    /// The code a signed-in User enters.
    pub code: String,
}

/// What a CLI learns when it polls its device login.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DeviceLoginState {
    /// No User approved this CLI yet.
    Pending,
    /// A User approved this CLI, and the token is now a session.
    Approved {
        /// The account that approved the terminal.
        account: Account,
    },
}

/// What the Space knows about a pairing before a User approves it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingRequest {
    /// The device identifier the machine polls with.
    pub device: String,
    /// The name the machine gave itself.
    pub machine: String,
    /// The folder on the machine the Computer uses.
    pub workspace: String,
}

/// A pairing a User claimed, as the start-up reconciliation sees it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PairingClaim {
    /// The User who entered the code.
    pub owner: Id,
    /// The Computer the claim is for.
    pub computer: Id,
    /// Whether the machine's token was recorded (`finalize_pairing` ran).
    pub finalized: bool,
}

/// An invitation an Admin made, as the pending list shows it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Invitation {
    /// The invitation identifier.
    pub id: Id,
    /// The label the maker gave it, or empty.
    pub label: String,
    /// When it was made, in microseconds.
    pub created_at: i64,
    /// When it stops working, in microseconds.
    pub expires_at: i64,
}

/// The Space's accounts, their tokens, its invitations, and its paired
/// Computers.
pub struct Identity {
    pool: SqlitePool,
}

/// What signed a session in: a browser, the CLI, or a client that did not say.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct SessionClient {
    /// The kind of client, such as `browser` or `cli`.
    pub kind: String,
    /// The name the client gave itself, or empty.
    pub name: String,
}

impl SessionClient {
    /// A client of a known kind and name.
    pub fn new(kind: &str, name: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            name: name.to_owned(),
        }
    }
}

/// One signed-in client of a User.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Session {
    /// The session's identifier, which the wire carries.
    pub id: Id,
    /// The kind of client that signed in.
    pub kind: String,
    /// The name the client gave itself, or empty.
    pub name: String,
    /// When the client signed in.
    pub created_at: i64,
    /// When the client last used its session.
    pub last_seen: i64,
}

/// A token's account and the session it belongs to.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Authenticated {
    /// The account.
    pub account: Account,
    /// The session that signed it in.
    pub session: Session,
}

/// What an Authenticator start left behind.
pub enum AuthenticatorStarted {
    /// A fresh seed is stored; the caller shows it once.
    Made,
    /// A confirmed seed stays; the caller removes it with a code first.
    Kept,
    /// The answer this command recorded when it ran before, without the seed.
    Recorded {
        /// The answer the command recorded.
        answer: Value,
    },
}

/// What a confirm or a removal left behind.
pub enum AuthenticatorChange {
    /// The seed changed, and the command recorded this answer.
    Changed {
        /// The answer the command recorded.
        answer: Value,
    },
    /// The answer this command recorded when it ran before.
    Recorded {
        /// The answer the command recorded.
        answer: Value,
    },
    /// No seed in that state waited, or the code's step was already used.
    Absent,
}

/// What a password sign-in reached.
pub enum Login {
    /// The client is signed in.
    Session {
        /// The account.
        account: Account,
        /// The session token.
        token: String,
    },
    /// The account has a confirmed Authenticator: the password checked out,
    /// and a code completes the sign-in.
    CodeRequired {
        /// The account.
        account: Account,
        /// The password hash the password was checked against, so a
        /// challenge can refuse to outlive a password change.
        password_hash: String,
        /// The confirmed seed's sealed bytes, so a challenge can refuse to
        /// outlive a reset or a new enrollment.
        sealed: Vec<u8>,
    },
}

impl Identity {
    /// Opens the identity tables in a home.
    pub async fn open(home: &Home) -> Result<Self, IdentityError> {
        let options = SqliteConnectOptions::new()
            .filename(home.db_path())
            .create_if_missing(true)
            .journal_mode(sqlx::sqlite::SqliteJournalMode::Wal)
            .synchronous(SqliteSynchronous::Normal)
            // Pairing writes are short transactions, but two of them can meet
            // on the writer lock (a claim, a reconciliation, two machines
            // starting at once). Wait for the other side like the record store
            // does instead of surfacing SQLITE_BUSY as a 500.
            .busy_timeout(Duration::from_secs(5));
        let mut connection = sqlx::SqliteConnection::connect_with(&options).await?;
        schema::migrate(&mut connection).await?;
        drop(connection);

        let pool = SqlitePoolOptions::new()
            .max_connections(2)
            .connect_with(options)
            .await?;

        Ok(Self { pool })
    }

    /// Returns whether the Space has any account.
    pub async fn has_accounts(&self) -> Result<bool, IdentityError> {
        let count: i64 = sqlx::query_scalar("SELECT COUNT(*) FROM accounts")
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
        let inserted = sqlx::query(
            "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at, role) \
             SELECT ?, ?, ?, 1, ?, 'owner' WHERE NOT EXISTS (SELECT 1 FROM accounts)",
        )
        .bind(id.to_string())
        .bind(&display_name)
        .bind(password_hash)
        .bind(created_at)
        .execute(&self.pool)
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
        let (token, _session) = self.issue_session(account.id, client).await?;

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
        let inserted = sqlx::query(
            "INSERT INTO accounts (id, display_name, password_hash, is_admin, created_at, role) \
             VALUES (?, ?, ?, ?, ?, ?)",
        )
        .bind(id.to_string())
        .bind(display_name)
        .bind(password_hash)
        .bind(role.administers())
        .bind(created_at)
        .bind(role.as_str())
        .execute(&self.pool)
        .await;
        match inserted {
            Ok(_) => {}
            Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                return Err(IdentityError::NameTaken);
            }
            Err(error) => return Err(error.into()),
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
        let row = sqlx::query(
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
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            let current: String =
                sqlx::query_scalar("SELECT password_hash FROM accounts WHERE id = ?")
                    .bind(account.id.to_string())
                    .fetch_one(&mut *connection)
                    .await?;
            if current != stored {
                return Err(IdentityError::InvalidCredentials);
            }
            let authenticator: Option<(Vec<u8>, i64)> =
                sqlx::query_as("SELECT sealed, confirmed FROM authenticators WHERE account_id = ?")
                    .bind(account.id.to_string())
                    .fetch_optional(&mut *connection)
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
                issue_session_in(&mut connection, account.id, client, None).await?;

            Ok(Login::Session { account, token })
        }
        .await;

        finish_immediate(&mut connection, result).await
    }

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
        let row = sqlx::query(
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
            sqlx::query(
                "DELETE FROM sessions \
                 WHERE token_hash = ? AND (last_seen <= ? OR created_at <= ?)",
            )
            .bind(digest.as_slice())
            .bind(idle)
            .bind(aged)
            .execute(&self.pool)
            .await?;

            return Ok(None);
        }
        let account = account_from_row(&row)?;
        let session = session_from_row(&row)?;

        // A write on every request would make the database a bottleneck; one a
        // minute keeps a session's last activity honest enough.
        touch_session(&self.pool, session.id, now).await?;

        Ok(Some(Authenticated { account, session }))
    }

    /// Returns the ids of every live session, without marking any seen.
    pub async fn live_session_ids(&self) -> Result<std::collections::HashSet<Id>, IdentityError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let rows = sqlx::query_scalar::<_, String>(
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
        let live: Option<i64> = sqlx::query_scalar(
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
        let live: Option<i64> = sqlx::query_scalar(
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
            sqlx::query(
                "DELETE FROM sessions \
                 WHERE id = ? AND account_id = ? \
                   AND (last_seen <= ? OR created_at <= ?)",
            )
            .bind(session.to_string())
            .bind(account.to_string())
            .bind(idle)
            .bind(aged)
            .execute(&self.pool)
            .await?;

            return Ok(false);
        }

        touch_session(&self.pool, session, now).await?;

        Ok(true)
    }

    /// Returns the sessions signed in as one account, newest first.
    pub async fn sessions(&self, account: Id) -> Result<Vec<Session>, IdentityError> {
        let (idle, aged) = liveness_cutoffs(Timestamp::now().as_microseconds());
        let rows = sqlx::query(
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

    /// Starts pairing a real Computer.
    ///
    /// The machine generated `token` and `poll_secret` and keeps them; the
    /// Space stores only their digests. The returned device identifier and
    /// code appear once.
    pub async fn begin_pairing(
        &self,
        machine: &str,
        workspace: &str,
        token: &str,
        poll_secret: &str,
    ) -> Result<PairingStart, IdentityError> {
        self.begin_pairing_from("", machine, workspace, token, poll_secret)
            .await
    }

    /// Starts a pairing from one source address.
    ///
    /// The source bounds how many waiting pairings one caller can create; it
    /// is not part of the pairing's identity.
    pub async fn begin_pairing_from(
        &self,
        source: &str,
        machine: &str,
        workspace: &str,
        token: &str,
        poll_secret: &str,
    ) -> Result<PairingStart, IdentityError> {
        self.begin_pairing_at(now(), source, machine, workspace, token, poll_secret)
            .await
    }

    /// Returns the state a machine polls for, or `None` when the device or
    /// secret is unknown, or no User approved the machine before the code
    /// expired. A poll never consumes the code.
    pub async fn pairing(
        &self,
        device: &str,
        poll_secret: &str,
    ) -> Result<Option<PairingState>, IdentityError> {
        self.pairing_at(now(), device, poll_secret).await
    }

    /// Looks up an unexpired, unclaimed code for a User to approve.
    ///
    /// Returns `None` when the code is unknown, already used, expired, or out
    /// of tries. A lookup that finds the pairing uses one try, so a code that
    /// is entered over and over stops working.
    pub async fn pairing_request(
        &self,
        code: &str,
    ) -> Result<Option<PairingRequest>, IdentityError> {
        self.pairing_request_at(now(), code).await
    }

    /// Starts a device login for a CLI without a session.
    ///
    /// The CLI generated its token and polling secret and keeps them; the
    /// Space stores only their digests. The returned device identifier and
    /// code appear once, and a signed-in User approves the code on any client.
    pub async fn begin_device_login(
        &self,
        source: &str,
        client: &str,
        token_hash: &[u8],
        poll_hash: &[u8],
    ) -> Result<DeviceLoginStart, IdentityError> {
        self.begin_device_login_at(now(), source, client, token_hash, poll_hash)
            .await
    }

    /// Returns the state a CLI polls its device login for.
    ///
    /// `None` means the device or secret is unknown, or the login expired
    /// before a User approved it. An approved login answers until its code
    /// expiry; the session token itself follows the ordinary token lifetime.
    pub async fn device_login(
        &self,
        device: &str,
        poll_secret: &str,
    ) -> Result<Option<DeviceLoginState>, IdentityError> {
        self.device_login_at(now(), device, poll_secret).await
    }

    /// Approves a CLI's device code as the signed-in User.
    ///
    /// One transaction claims the unexpired code, binds it to the User, records
    /// the command identifier (so a retry can answer the same account), and
    /// inserts the CLI's token hash. A token already in use is refused without
    /// rebinding the code or the other session.
    pub async fn approve_device_login(
        &self,
        code: &str,
        owner: Id,
        command: Id,
    ) -> Result<Account, IdentityError> {
        self.approve_device_login_at(now(), code, owner, command)
            .await
    }

    /// Returns the account a device approval bound to this command, when the
    /// retry names the same account and code.
    ///
    /// A command id is not enough: an old approval must not answer a different
    /// User or a different code. Both are checked against the approved row, so
    /// only the original request can replay its result.
    pub async fn device_approval_for_command(
        &self,
        command: Id,
        code: &str,
        owner: Id,
    ) -> Result<Option<Account>, IdentityError> {
        let row = sqlx::query(
            "SELECT a.id, a.display_name, a.is_admin, a.role, l.owner, l.code_hash \
             FROM device_logins l JOIN accounts a ON a.id = l.owner \
             WHERE l.command = ?",
        )
        .bind(command.to_string())
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let approved_owner: String = row.try_get("owner")?;
        if approved_owner != owner.to_string() {
            return Ok(None);
        }
        let approved_code: Vec<u8> = row.try_get("code_hash")?;
        let requested_code = digest(&normalize_code(code));
        let matches: bool = requested_code
            .as_slice()
            .ct_eq(approved_code.as_slice())
            .into();
        if !matches {
            return Ok(None);
        }

        Ok(Some(account_from_row(&row)?))
    }

    /// Returns the account a device approval already bound to this command.
    ///
    /// A command that committed its approval but did not record its result can
    /// answer a retry from this row instead of claiming a second device login.
    pub async fn device_login_by_command(
        &self,
        command: Id,
    ) -> Result<Option<Account>, IdentityError> {
        let row = sqlx::query(
            "SELECT a.id, a.display_name, a.is_admin, a.role FROM device_logins l \
             JOIN accounts a ON a.id = l.owner WHERE l.command = ?",
        )
        .bind(command.to_string())
        .fetch_optional(&self.pool)
        .await?;

        row.as_ref().map(account_from_row).transpose()
    }

    /// Claims a pairing for a User before the Computer is recorded.
    ///
    /// One transaction wins the code (`owner IS NULL` is the compare-and-set
    /// that stops two Users from claiming the same machine) and reserves the
    /// machine's token row, unfinalized. The token's primary key is then the
    /// database's word that no other Computer can take it, and the machine
    /// keeps polling pending. The caller records the Computer and
    /// [`finalize_pairing`](Self::finalize_pairing); if either fails it calls
    /// [`release_pairing`](Self::release_pairing) so the code works again.
    pub async fn reserve_pairing(
        &self,
        code: &str,
        owner: Id,
        computer: Id,
    ) -> Result<bool, IdentityError> {
        self.reserve_pairing_at(now(), code, owner, computer).await
    }

    /// Finishes a claim by marking the reserved token final.
    ///
    /// Returns `false` when the claim is gone (rolled back by a failed
    /// command, or by the start-up reconciliation). Idempotent: calling it
    /// again for the same Computer keeps one final token row. A pre-v3 claim
    /// has no reserved row, so this writes the final one to heal it.
    pub async fn finalize_pairing(&self, owner: Id, computer: Id) -> Result<bool, IdentityError> {
        self.finalize_pairing_at(now(), owner, computer).await
    }

    /// Rolls a claim back so the code can be claimed again.
    ///
    /// A failed command's claim left no record, so the machine must stay
    /// pending and the code must remain usable. Any token row written for the
    /// claim is removed as well, so authentication never names a Computer the
    /// record does not hold.
    pub async fn release_pairing(&self, owner: Id, computer: Id) -> Result<bool, IdentityError> {
        self.release_pairing_at(owner, computer).await
    }

    /// Moves a claim past its expiry, for tests that exercise recovery.
    ///
    /// Production code never does this: it only makes a row that a real clock
    /// would have expired reachable without waiting the fifteen minutes.
    #[cfg(feature = "test-support")]
    pub(crate) async fn expire_pairing_for_test(
        &self,
        owner: Id,
        computer: Id,
    ) -> Result<(), IdentityError> {
        sqlx::query("UPDATE computer_codes SET expires_at = 0 WHERE owner = ? AND computer = ?")
            .bind(owner.to_string())
            .bind(computer.to_string())
            .execute(&self.pool)
            .await?;

        Ok(())
    }

    /// Returns every pairing that a User claimed, final or not.
    ///
    /// The Space reconciles these with its record at start: a claim whose
    /// Computer is not recorded is rolled back, and a recorded Computer whose
    /// claim is not final is finished. That closes both crash windows between
    /// claiming a code, appending the record, and writing the token.
    pub async fn pairing_claims(&self) -> Result<Vec<PairingClaim>, IdentityError> {
        let rows = sqlx::query(
            "SELECT c.owner, c.computer, \
             EXISTS(SELECT 1 FROM computer_tokens t \
                    WHERE t.token_hash = c.token_hash AND t.computer_id = c.computer \
                      AND t.finalized = 1) AS finalized \
             FROM computer_codes c WHERE c.owner IS NOT NULL",
        )
        .fetch_all(&self.pool)
        .await?;
        let mut claims = Vec::with_capacity(rows.len());
        for row in rows {
            let owner: Option<String> = row.try_get("owner")?;
            let computer: Option<String> = row.try_get("computer")?;
            let (Some(owner), Some(computer)) = (owner, computer) else {
                return Err(IdentityError::Corrupt);
            };
            claims.push(PairingClaim {
                owner: owner.parse().map_err(|_| IdentityError::Corrupt)?,
                computer: computer.parse().map_err(|_| IdentityError::Corrupt)?,
                finalized: row.try_get("finalized")?,
            });
        }

        Ok(claims)
    }

    /// Returns the Space's Owner, once the first User has joined.
    pub async fn owner_account(&self) -> Result<Option<Account>, IdentityError> {
        let row = sqlx::query(
            "SELECT id, display_name, is_admin, role FROM accounts \
             WHERE role = 'owner' LIMIT 1",
        )
        .fetch_optional(&self.pool)
        .await?;

        row.as_ref().map(account_from_row).transpose()
    }

    /// Returns every account identifier the Space holds.
    pub async fn account_ids(&self) -> Result<Vec<Id>, IdentityError> {
        let rows = sqlx::query("SELECT id FROM accounts")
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
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        sqlx::query("DELETE FROM sessions WHERE account_id = ?")
            .bind(account.to_string())
            .execute(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM authenticators WHERE account_id = ?")
            .bind(account.to_string())
            .execute(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM passkeys WHERE account_id = ?")
            .bind(account.to_string())
            .execute(&mut *transaction)
            .await?;
        sqlx::query("DELETE FROM accounts WHERE id = ?")
            .bind(account.to_string())
            .execute(&mut *transaction)
            .await?;
        transaction.commit().await?;

        Ok(())
    }

    /// Sets an account's role and keeps its legacy Admin flag in step.
    pub async fn set_role(&self, account: Id, role: Role) -> Result<bool, IdentityError> {
        let updated = sqlx::query(
            "UPDATE accounts SET role = ?, is_admin = ? \
             WHERE id = ? AND (role <> ? OR is_admin <> ?)",
        )
        .bind(role.as_str())
        .bind(role.administers())
        .bind(account.to_string())
        .bind(role.as_str())
        .bind(role.administers())
        .execute(&self.pool)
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

    /// Makes an invitation link and returns it with the secret it carries.
    ///
    /// The invitation takes the given identifier, so a repeated call answers
    /// that same invitation and makes nothing new. The secret is returned
    /// once: the Space keeps only its digest.
    pub async fn create_invitation(
        &self,
        id: Id,
        created_by: Id,
    ) -> Result<(Invitation, Option<String>), IdentityError> {
        self.create_invitation_at(id, now(), created_by, "").await
    }

    /// Makes an invitation link at an explicit instant.
    async fn create_invitation_at(
        &self,
        id: Id,
        created_at: i64,
        created_by: Id,
        label: &str,
    ) -> Result<(Invitation, Option<String>), IdentityError> {
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            if let Some(invitation) = existing_invitation(&mut connection, id, created_by).await? {
                return Ok((invitation, None));
            }

            let (invitation, secret) =
                insert_invitation(&mut connection, id, created_at, created_by, label).await?;

            Ok((invitation, Some(secret)))
        }
        .await;

        finish_immediate(&mut connection, result).await
    }

    /// Makes an invitation for one command, recording its answer in the same
    /// transaction.
    ///
    /// A crash either leaves both the invitation and the command's answer or
    /// neither, so a retry never makes a second invitation, and it never
    /// hands the secret out twice. A new invitation leaves every pending one
    /// in place: each admits one User on its own.
    ///
    /// The recorded answer and the caller's authority are checked before the
    /// label, so a command identifier held by another account, or reused for
    /// another request, answers the same refusal whatever label it carries.
    pub async fn create_invitation_for_command(
        &self,
        command: Id,
        fingerprint: &str,
        created_by: Id,
        administers: bool,
        label: &str,
    ) -> Result<InvitationCreated, IdentityError> {
        let created_at = now();
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            if let Some(answer) =
                recorded_identity_command(&mut connection, command, fingerprint, created_by).await?
            {
                let notice = notice_for(&mut connection, command).await?;
                return Ok(InvitationCreated::Recorded { answer, notice });
            }
            if !administers {
                return Err(IdentityError::Forbidden);
            }
            let label = validate_label(label)?;

            let (invitation, secret) =
                insert_invitation(&mut connection, command, created_at, created_by, &label).await?;
            let answer = invitation_created_answer(&invitation, created_by)?;
            record_command_answer(&mut connection, command, fingerprint, &answer).await?;
            let notice = record_notice(&mut connection, command, created_by).await?;

            Ok(InvitationCreated::Made {
                invitation,
                secret,
                answer,
                notice,
            })
        }
        .await;

        finish_immediate(&mut connection, result).await
    }

    /// Returns the invitations that still admit one User, oldest first.
    pub async fn invitations(&self) -> Result<Vec<Invitation>, IdentityError> {
        let rows = sqlx::query(
            "SELECT id, label, created_at, expires_at FROM invitations \
             WHERE claimed_by IS NULL AND expires_at > ? \
             ORDER BY created_at ASC, id ASC",
        )
        .bind(now())
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|row| -> Result<Invitation, IdentityError> {
                let id: String = row.try_get("id")?;
                Ok(Invitation {
                    id: id.parse().map_err(|_| IdentityError::Corrupt)?,
                    label: row.try_get("label")?,
                    created_at: row.try_get("created_at")?,
                    expires_at: row.try_get("expires_at")?,
                })
            })
            .collect()
    }

    /// Revokes a pending invitation. Returns whether one was revoked.
    ///
    /// An invitation a join is already claiming stays: the join owns it until
    /// it finishes or the start-up repair releases it.
    pub async fn revoke_invitation(&self, invitation: Id) -> Result<bool, IdentityError> {
        let deleted = sqlx::query("DELETE FROM invitations WHERE id = ? AND claimed_by IS NULL")
            .bind(invitation.to_string())
            .execute(&self.pool)
            .await?;

        Ok(deleted.rows_affected() > 0)
    }

    /// Revokes a pending invitation for one command, recording its answer in
    /// the same transaction.
    ///
    /// A crash either leaves the invitation revoked with its answer recorded
    /// or leaves both, so a retry answers from the record or finds the
    /// invitation already gone rather than inventing a success. The other
    /// pending invitations stay.
    ///
    /// The recorded answer's account and the caller's authority are checked
    /// before anything else, so another account's command identifier answers
    /// the same refusal whatever it carries.
    pub async fn revoke_invitation_for_command(
        &self,
        command: Id,
        fingerprint: &str,
        created_by: Id,
        invitation: Id,
        administers: bool,
    ) -> Result<InvitationRevoked, IdentityError> {
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            if let Some(answer) =
                recorded_identity_command(&mut connection, command, fingerprint, created_by).await?
            {
                let notice = notice_for(&mut connection, command).await?;
                return Ok(InvitationRevoked::Recorded { answer, notice });
            }
            if !administers {
                return Err(IdentityError::Forbidden);
            }

            let deleted =
                sqlx::query("DELETE FROM invitations WHERE id = ? AND claimed_by IS NULL")
                    .bind(invitation.to_string())
                    .execute(&mut *connection)
                    .await?;
            if deleted.rows_affected() == 0 {
                return Ok(InvitationRevoked::Absent);
            }
            let answer = serde_json::json!({
                "user": created_by.to_string(),
                "invitation": invitation.to_string(),
                "revoked": true,
            });
            record_command_answer(&mut connection, command, fingerprint, &answer).await?;
            let notice = record_notice(&mut connection, command, created_by).await?;

            Ok(InvitationRevoked::Revoked { answer, notice })
        }
        .await;

        finish_immediate(&mut connection, result).await
    }

    /// Returns the notices a change still owes, with their author.
    ///
    /// A start replays them, so a crash between a change's transaction and its
    /// event's append loses no notification.
    pub async fn pending_notices(&self) -> Result<Vec<(Id, Id, Id)>, IdentityError> {
        let rows = sqlx::query(
            "SELECT command_id, event_command, author FROM invitation_notices \
             ORDER BY created_at ASC, command_id ASC",
        )
        .fetch_all(&self.pool)
        .await?;

        rows.iter()
            .map(|row| -> Result<(Id, Id, Id), IdentityError> {
                let command: String = row.try_get("command_id")?;
                let event_command: String = row.try_get("event_command")?;
                let author: String = row.try_get("author")?;
                let parse = |text: &str| text.parse::<Id>().map_err(|_| IdentityError::Corrupt);

                Ok((parse(&command)?, parse(&event_command)?, parse(&author)?))
            })
            .collect()
    }

    /// Forgets a notice whose event the record now holds.
    pub async fn clear_notice(&self, command: Id) -> Result<(), IdentityError> {
        sqlx::query("DELETE FROM invitation_notices WHERE command_id = ?")
            .bind(command.to_string())
            .execute(&self.pool)
            .await?;

        Ok(())
    }

    /// Claims an invitation for one account that is about to be created.
    ///
    /// The claim is one conditional update, so two joins that present the same
    /// secret cannot both take it.
    pub async fn reserve_invitation(
        &self,
        secret: &str,
        account: Id,
    ) -> Result<bool, IdentityError> {
        let secret_hash = digest(secret);
        let claimed = sqlx::query(
            "UPDATE invitations SET claimed_by = ? \
             WHERE secret_hash = ? AND claimed_by IS NULL AND expires_at > ?",
        )
        .bind(account.to_string())
        .bind(secret_hash.as_slice())
        .bind(now())
        .execute(&self.pool)
        .await?;

        Ok(claimed.rows_affected() > 0)
    }

    /// Finishes the invitation a join claimed: it admits no one else.
    pub async fn finalize_invitation(&self, account: Id) -> Result<(), IdentityError> {
        sqlx::query("DELETE FROM invitations WHERE claimed_by = ?")
            .bind(account.to_string())
            .execute(&self.pool)
            .await?;

        Ok(())
    }

    /// Releases the invitation a join claimed, so it admits one User again.
    pub async fn release_invitation(&self, account: Id) -> Result<(), IdentityError> {
        sqlx::query("UPDATE invitations SET claimed_by = NULL WHERE claimed_by = ?")
            .bind(account.to_string())
            .execute(&self.pool)
            .await?;

        Ok(())
    }

    /// Returns the accounts whose join claimed an invitation and has not
    /// finished.
    pub async fn invitation_claims(&self) -> Result<Vec<Id>, IdentityError> {
        let rows = sqlx::query("SELECT claimed_by FROM invitations WHERE claimed_by IS NOT NULL")
            .fetch_all(&self.pool)
            .await?;

        rows.iter()
            .map(|row| -> Result<Id, IdentityError> {
                let account: String = row.try_get("claimed_by")?;
                account.parse().map_err(|_| IdentityError::Corrupt)
            })
            .collect()
    }

    /// Forgets every local ticket.
    ///
    /// A local ticket is bound to one start of the Space, so a new start
    /// forgets whatever a previous one left before it issues its own.
    pub async fn clear_local_tickets(&self) -> Result<(), IdentityError> {
        sqlx::query("DELETE FROM computer_tickets")
            .execute(&self.pool)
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
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            let now = now();
            let expires_at = now.saturating_add(i64::try_from(ttl.as_micros()).unwrap_or(i64::MAX));
            sqlx::query("DELETE FROM computer_tickets WHERE expires_at <= ?")
                .bind(now)
                .execute(&mut *connection)
                .await?;
            let held: i64 =
                sqlx::query_scalar("SELECT COUNT(*) FROM computer_tickets WHERE owner = ?")
                    .bind(&owner_bytes)
                    .fetch_one(&mut *connection)
                    .await?;
            if held >= MAX_LOCAL_TICKETS_PER_OWNER {
                let excess = held - (MAX_LOCAL_TICKETS_PER_OWNER - 1);
                sqlx::query(
                    "DELETE FROM computer_tickets WHERE ticket_hash IN (\
                     SELECT ticket_hash FROM computer_tickets WHERE owner = ? \
                     ORDER BY created_at ASC, rowid ASC LIMIT ?)",
                )
                .bind(&owner_bytes)
                .bind(excess)
                .execute(&mut *connection)
                .await?;
            }
            sqlx::query(
                "INSERT INTO computer_tickets (ticket_hash, owner, created_at, expires_at) \
                 VALUES (?, ?, ?, ?)",
            )
            .bind(ticket_hash.as_slice())
            .bind(&owner_bytes)
            .bind(now)
            .bind(expires_at)
            .execute(&mut *connection)
            .await?;

            Ok(ticket_hash)
        }
        .await;

        finish_immediate(&mut connection, result).await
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
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            sqlx::query("DELETE FROM computer_tickets WHERE expires_at <= ?")
                .bind(now)
                .execute(&mut *connection)
                .await?;
            let owner: Option<Vec<u8>> =
                sqlx::query_scalar("SELECT owner FROM computer_tickets WHERE ticket_hash = ?")
                    .bind(ticket_hash.as_slice())
                    .fetch_optional(&mut *connection)
                    .await?;
            let Some(owner) = owner else {
                return Ok(None);
            };
            let owner = String::from_utf8(owner).map_err(|_| IdentityError::Corrupt)?;
            let deleted = sqlx::query("DELETE FROM computer_tickets WHERE ticket_hash = ?")
                .bind(ticket_hash.as_slice())
                .execute(&mut *connection)
                .await?;
            if deleted.rows_affected() != 1 {
                return Ok(None);
            }
            let owner = owner.parse::<Id>().map_err(|_| IdentityError::Corrupt)?;

            Ok(Some((owner, ticket_hash)))
        }
        .await;

        finish_immediate(&mut connection, result).await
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
        let computers: Vec<String> =
            sqlx::query_scalar("SELECT DISTINCT computer_id FROM computer_tokens")
                .fetch_all(&self.pool)
                .await?;
        let recorded: std::collections::HashSet<String> =
            recorded.iter().map(ToString::to_string).collect();
        let mut removed = 0;
        for computer in computers {
            if !recorded.contains(&computer) {
                removed += sqlx::query("DELETE FROM computer_tokens WHERE computer_id = ?")
                    .bind(&computer)
                    .execute(&self.pool)
                    .await?
                    .rows_affected() as usize;
            }
        }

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
        sqlx::query(
            "INSERT INTO computer_tokens (token_hash, computer_id, created_at, finalized) \
             VALUES (?, ?, ?, 1)",
        )
        .bind(digest(credential).as_slice())
        .bind(computer.to_string())
        .bind(now())
        .execute(&self.pool)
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
        sqlx::query(
            "INSERT OR IGNORE INTO computer_tokens (token_hash, computer_id, created_at, finalized) \
             VALUES (?, ?, ?, 1)",
        )
        .bind(digest(credential).as_slice())
        .bind(computer.to_string())
        .bind(now())
        .execute(&self.pool)
        .await?;

        Ok(())
    }

    /// Forgets a Computer token whose Computer could not be recorded.
    pub async fn forget_computer_token(&self, credential: &str) -> Result<(), IdentityError> {
        sqlx::query("DELETE FROM computer_tokens WHERE token_hash = ?")
            .bind(digest(credential).as_slice())
            .execute(&self.pool)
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
        let mut connection = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await?;
        let result = async {
            let hashes: Vec<Vec<u8>> =
                sqlx::query_scalar("SELECT token_hash FROM computer_tokens WHERE computer_id = ?")
                    .bind(computer.to_string())
                    .fetch_all(&mut *connection)
                    .await?;
            let removed_token = sqlx::query("DELETE FROM computer_tokens WHERE computer_id = ?")
                .bind(computer.to_string())
                .execute(&mut *connection)
                .await?
                .rows_affected()
                > 0;
            sqlx::query("DELETE FROM computer_codes WHERE computer = ?")
                .bind(computer.to_string())
                .execute(&mut *connection)
                .await?;
            // A pairing started by the same machine but not approved yet
            // holds the same token hash; approving it after the revoke would
            // mint a fresh token the old daemon could use. Forget it too.
            for hash in hashes {
                sqlx::query("DELETE FROM computer_codes WHERE token_hash = ?")
                    .bind(hash)
                    .execute(&mut *connection)
                    .await?;
            }

            Ok(removed_token)
        }
        .await;
        match result {
            Ok(removed) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(removed)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    /// Returns the Computer a machine token belongs to.
    pub async fn authenticate_computer(&self, token: &str) -> Result<Option<Id>, IdentityError> {
        let digest = digest(token);
        let computer: Option<String> = sqlx::query_scalar(
            "SELECT computer_id FROM computer_tokens WHERE token_hash = ? AND finalized = 1",
        )
        .bind(digest.as_slice())
        .fetch_optional(&self.pool)
        .await?;

        computer
            .map(|computer| computer.parse().map_err(|_| IdentityError::Corrupt))
            .transpose()
    }

    async fn begin_device_login_at(
        &self,
        now: i64,
        source: &str,
        client: &str,
        token_hash: &[u8],
        poll_hash: &[u8],
    ) -> Result<DeviceLoginStart, IdentityError> {
        if token_hash.len() != 32 || poll_hash.len() != 32 {
            return Err(IdentityError::Corrupt);
        }
        let device = random_base64(DEVICE_BYTES);
        let expires_at = now.saturating_add(PAIRING_TTL_SECS.saturating_mul(1_000_000));
        let mut connection = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await?;
        let result = async {
            sqlx::query("DELETE FROM device_logins WHERE expires_at <= ? AND owner IS NULL")
                .bind(now)
                .execute(&mut *connection)
                .await?;
            let waiting: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM device_logins WHERE owner IS NULL AND expires_at > ?",
            )
            .bind(now)
            .fetch_one(&mut *connection)
            .await?;
            if waiting >= MAX_PENDING_PAIRINGS {
                return Err(IdentityError::TooManyPending);
            }
            let from_source: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM device_logins \
                 WHERE owner IS NULL AND expires_at > ? AND source = ?",
            )
            .bind(now)
            .bind(source)
            .fetch_one(&mut *connection)
            .await?;
            if from_source >= MAX_PENDING_PER_SOURCE {
                return Err(IdentityError::TooManyPending);
            }
            // A code names one login. Generate until the hash is free in both
            // the waiting and the already-approved rows; BEGIN IMMEDIATE
            // holds the write lock, so no other start can take it meanwhile.
            let (code, code_hash) = loop {
                let code = random_code();
                let code_hash = digest(&code);
                let taken: Option<i64> =
                    sqlx::query_scalar("SELECT 1 FROM device_logins WHERE code_hash = ? LIMIT 1")
                        .bind(code_hash.as_slice())
                        .fetch_optional(&mut *connection)
                        .await?;
                if taken.is_none() {
                    break (code, code_hash);
                }
            };
            sqlx::query(
                "INSERT INTO device_logins (\
                 device_id, code_hash, poll_hash, token_hash, client, source, \
                 created_at, expires_at, tries, owner, command) \
                 VALUES (?, ?, ?, ?, ?, ?, ?, ?, 0, NULL, NULL)",
            )
            .bind(&device)
            .bind(code_hash.as_slice())
            .bind(poll_hash)
            .bind(token_hash)
            .bind(client)
            .bind(source)
            .bind(now)
            .bind(expires_at)
            .execute(&mut *connection)
            .await?;

            Ok(code)
        }
        .await;
        match result {
            Ok(code) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(DeviceLoginStart { device, code })
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    async fn device_login_at(
        &self,
        now: i64,
        device: &str,
        poll_secret: &str,
    ) -> Result<Option<DeviceLoginState>, IdentityError> {
        let row = sqlx::query(
            "SELECT poll_hash, token_hash, owner, expires_at FROM device_logins \
             WHERE device_id = ?",
        )
        .bind(device)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };
        let poll_hash: Vec<u8> = row.try_get("poll_hash")?;
        let matches: bool = digest(poll_secret)
            .as_slice()
            .ct_eq(poll_hash.as_slice())
            .into();
        if !matches {
            return Ok(None);
        }
        let expires_at: i64 = row.try_get("expires_at")?;
        if now >= expires_at {
            return Ok(None);
        }
        let token_hash: Vec<u8> = row.try_get("token_hash")?;
        let owner: Option<String> = row.try_get("owner")?;
        let Some(owner) = owner else {
            return Ok(Some(DeviceLoginState::Pending));
        };
        // The approval transaction inserts the token and binds the owner
        // together. A row whose session token is gone has no approved session
        // to hand out; the CLI keeps waiting until the code expires.
        let account = sqlx::query(
            "SELECT a.id, a.display_name, a.is_admin, a.role FROM sessions s \
             JOIN accounts a ON a.id = s.account_id \
             WHERE s.token_hash = ? AND s.account_id = ?",
        )
        .bind(token_hash.as_slice())
        .bind(&owner)
        .fetch_optional(&self.pool)
        .await?;
        match account {
            Some(ref row) => Ok(Some(DeviceLoginState::Approved {
                account: account_from_row(row)?,
            })),
            None => Ok(Some(DeviceLoginState::Pending)),
        }
    }

    async fn approve_device_login_at(
        &self,
        now: i64,
        code: &str,
        owner: Id,
        command: Id,
    ) -> Result<Account, IdentityError> {
        let code_hash = digest(&normalize_code(code));
        let mut connection = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await?;
        let result = async {
            let updated = sqlx::query(
                "UPDATE device_logins SET owner = ?, command = ?, tries = tries + 1 \
                 WHERE code_hash = ? AND owner IS NULL AND expires_at > ? AND tries < ?",
            )
            .bind(owner.to_string())
            .bind(command.to_string())
            .bind(code_hash.as_slice())
            .bind(now)
            .bind(MAX_CODE_TRIES)
            .execute(&mut *connection)
            .await?;
            if updated.rows_affected() != 1 {
                return Err(IdentityError::InvalidDeviceCode);
            }
            let token_hash: Vec<u8> =
                sqlx::query_scalar("SELECT token_hash FROM device_logins WHERE code_hash = ?")
                    .bind(code_hash.as_slice())
                    .fetch_one(&mut *connection)
                    .await?;
            let client: String =
                sqlx::query_scalar("SELECT client FROM device_logins WHERE code_hash = ?")
                    .bind(code_hash.as_slice())
                    .fetch_one(&mut *connection)
                    .await?;
            let inserted = sqlx::query(
                "INSERT INTO sessions (id, token_hash, account_id, kind, name, created_at, last_seen) \
                 VALUES (?, ?, ?, 'cli', ?, ?, ?)",
            )
            .bind(Id::new().to_string())
            .bind(token_hash.as_slice())
            .bind(owner.to_string())
            .bind(client)
            .bind(now)
            .bind(now)
            .execute(&mut *connection)
            .await;
            if let Err(sqlx::Error::Database(error)) = inserted {
                if error.is_unique_violation() {
                    return Err(IdentityError::TokenTaken);
                }
                return Err(sqlx::Error::Database(error).into());
            }
            inserted.map_err(IdentityError::Database)?;
            let row =
                sqlx::query("SELECT id, display_name, is_admin, role FROM accounts WHERE id = ?")
                    .bind(owner.to_string())
                    .fetch_one(&mut *connection)
                    .await?;
            account_from_row(&row)
        }
        .await;
        match result {
            Ok(account) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(account)
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    async fn begin_pairing_at(
        &self,
        now: i64,
        source: &str,
        machine: &str,
        workspace: &str,
        token: &str,
        poll_secret: &str,
    ) -> Result<PairingStart, IdentityError> {
        let device = random_base64(DEVICE_BYTES);
        let poll_hash = digest(poll_secret);
        let token_hash = digest(token);
        let expires_at = now.saturating_add(PAIRING_TTL_SECS.saturating_mul(1_000_000));
        // One write transaction holds the quota check and the insert together:
        // `BEGIN IMMEDIATE` takes the write lock up front, so two machines
        // starting at once cannot both read a count under the cap and insert.
        let mut connection = self.pool.acquire().await?;
        sqlx::query("BEGIN IMMEDIATE")
            .execute(&mut *connection)
            .await?;
        let inserted = async {
            // An expired pairing can never be approved again, so its row stops
            // holding a place. Only an unclaimed row is cleaned up here: a
            // claim belongs to a command or the start-up reconciliation, never
            // to the expiry sweeper.
            sqlx::query("DELETE FROM computer_codes WHERE expires_at <= ? AND owner IS NULL")
                .bind(now)
                .execute(&mut *connection)
                .await?;
            let waiting: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM computer_codes WHERE owner IS NULL AND expires_at > ?",
            )
            .bind(now)
            .fetch_one(&mut *connection)
            .await?;
            if waiting >= MAX_PENDING_PAIRINGS {
                return Err(IdentityError::TooManyPending);
            }
            let from_source: i64 = sqlx::query_scalar(
                "SELECT COUNT(*) FROM computer_codes \
                 WHERE owner IS NULL AND expires_at > ? AND source = ?",
            )
            .bind(now)
            .bind(source)
            .fetch_one(&mut *connection)
            .await?;
            if from_source >= MAX_PENDING_PER_SOURCE {
                return Err(IdentityError::TooManyPending);
            }
            // A waiting code names one machine. Generate until the hash is
            // free; BEGIN IMMEDIATE holds the write lock, so no other start
            // can take the hash between this check and the insert.
            let (code, code_hash) = loop {
                let code = random_code();
                let code_hash = digest(&code);
                let taken: Option<i64> =
                    sqlx::query_scalar("SELECT 1 FROM computer_codes WHERE code_hash = ? LIMIT 1")
                        .bind(code_hash.as_slice())
                        .fetch_optional(&mut *connection)
                        .await?;
                if taken.is_none() {
                    break (code, code_hash);
                }
            };
            sqlx::query(
                "INSERT INTO computer_codes (\
                 device_id, code_hash, poll_hash, token_hash, machine, workspace, \
                 owner, computer, created_at, expires_at, tries, source) \
                 VALUES (?, ?, ?, ?, ?, ?, NULL, NULL, ?, ?, 0, ?)",
            )
            .bind(&device)
            .bind(code_hash.as_slice())
            .bind(poll_hash.as_slice())
            .bind(token_hash.as_slice())
            .bind(machine)
            .bind(workspace)
            .bind(now)
            .bind(expires_at)
            .bind(source)
            .execute(&mut *connection)
            .await?;

            Ok(code)
        }
        .await;
        match inserted {
            Ok(code) => {
                sqlx::query("COMMIT").execute(&mut *connection).await?;
                Ok(PairingStart { device, code })
            }
            Err(error) => {
                let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
                Err(error)
            }
        }
    }

    async fn pairing_at(
        &self,
        now: i64,
        device: &str,
        poll_secret: &str,
    ) -> Result<Option<PairingState>, IdentityError> {
        let row = sqlx::query(
            "SELECT poll_hash, token_hash, owner, computer, expires_at FROM computer_codes \
             WHERE device_id = ?",
        )
        .bind(device)
        .fetch_optional(&self.pool)
        .await?;
        let Some(row) = row else {
            return Ok(None);
        };

        let poll_hash: Vec<u8> = row.try_get("poll_hash")?;
        let matches: bool = digest(poll_secret)
            .as_slice()
            .ct_eq(poll_hash.as_slice())
            .into();
        if !matches {
            return Ok(None);
        }

        // A pairing outlives its usefulness with its code: even an approved
        // row stops answering once the pairing expired. The Computer and its
        // token stay usable; only the poll answer goes away.
        let expires_at: i64 = row.try_get("expires_at")?;
        if now >= expires_at {
            return Ok(None);
        }
        let token_hash: Vec<u8> = row.try_get("token_hash")?;
        let owner: Option<String> = row.try_get("owner")?;
        let computer: Option<String> = row.try_get("computer")?;
        match (owner, computer) {
            (Some(_), Some(computer)) => {
                let computer: Id = computer.parse().map_err(|_| IdentityError::Corrupt)?;
                // A claim that was not finished has no token row: the machine
                // stays pending until the Space recorded its Computer and
                // finalized the pairing.
                let finalized: bool = sqlx::query_scalar(
                    "SELECT EXISTS(SELECT 1 FROM computer_tokens \
                     WHERE token_hash = ? AND computer_id = ? AND finalized = 1)",
                )
                .bind(token_hash.as_slice())
                .bind(computer.to_string())
                .fetch_one(&self.pool)
                .await?;
                if finalized {
                    Ok(Some(PairingState::Approved { computer }))
                } else {
                    Ok(Some(PairingState::Pending))
                }
            }
            (None, None) => Ok(Some(PairingState::Pending)),
            _ => Err(IdentityError::Corrupt),
        }
    }

    async fn pairing_request_at(
        &self,
        now: i64,
        code: &str,
    ) -> Result<Option<PairingRequest>, IdentityError> {
        let code_hash = digest(&normalize_code(code));
        // Reserve the write lock before reading, so another writer cannot make
        // this snapshot stale between a check and its write.
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let updated = sqlx::query(
            "UPDATE computer_codes SET tries = tries + 1 \
             WHERE code_hash = ? AND owner IS NULL AND expires_at > ? AND tries < ?",
        )
        .bind(code_hash.as_slice())
        .bind(now)
        .bind(MAX_CODE_TRIES)
        .execute(&mut *transaction)
        .await?;
        if updated.rows_affected() != 1 {
            transaction.rollback().await?;
            return Ok(None);
        }
        let row = sqlx::query(
            "SELECT device_id, machine, workspace FROM computer_codes WHERE code_hash = ?",
        )
        .bind(code_hash.as_slice())
        .fetch_one(&mut *transaction)
        .await?;
        transaction.commit().await?;

        Ok(Some(PairingRequest {
            device: row.try_get("device_id")?,
            machine: row.try_get("machine")?,
            workspace: row.try_get("workspace")?,
        }))
    }

    async fn reserve_pairing_at(
        &self,
        now: i64,
        code: &str,
        owner: Id,
        computer: Id,
    ) -> Result<bool, IdentityError> {
        let code_hash = digest(&normalize_code(code));
        let owner = owner.to_string();
        let computer = computer.to_string();
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            // The compare-and-set is the claim: one update wins the row, and
            // no other statement can run between the check and the write.
            let updated = sqlx::query(
                "UPDATE computer_codes SET owner = ?, computer = ? \
                 WHERE code_hash = ? AND owner IS NULL AND expires_at > ? AND tries < ?",
            )
            .bind(&owner)
            .bind(&computer)
            .bind(code_hash.as_slice())
            .bind(now)
            .bind(MAX_CODE_TRIES)
            .execute(&mut *connection)
            .await?;
            if updated.rows_affected() != 1 {
                return Ok(false);
            }
            let token_hash: Vec<u8> = sqlx::query_scalar(
                "SELECT token_hash FROM computer_codes WHERE owner = ? AND computer = ?",
            )
            .bind(&owner)
            .bind(&computer)
            .fetch_one(&mut *connection)
            .await?;
            // Reserve the machine's token here, before the Computer is
            // published. The primary key is the uniqueness constraint: if the
            // token already belongs to another claim or Computer, the reserve
            // fails and the whole claim rolls back, so no Computer can be
            // recorded with a token it cannot own.
            let inserted = sqlx::query(
                "INSERT INTO computer_tokens (token_hash, computer_id, created_at, finalized) \
                 VALUES (?, ?, ?, 0)",
            )
            .bind(token_hash.as_slice())
            .bind(&computer)
            .bind(now)
            .execute(&mut *connection)
            .await;
            match inserted {
                Ok(_) => {}
                Err(sqlx::Error::Database(error)) if error.is_unique_violation() => {
                    return Err(IdentityError::TokenTaken);
                }
                Err(error) => return Err(error.into()),
            }

            Ok(true)
        }
        .await;

        finish_immediate(&mut connection, result).await
    }

    async fn finalize_pairing_at(
        &self,
        now: i64,
        owner: Id,
        computer: Id,
    ) -> Result<bool, IdentityError> {
        let owner = owner.to_string();
        let computer = computer.to_string();
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            let token_hash: Option<Vec<u8>> = sqlx::query_scalar(
                "SELECT token_hash FROM computer_codes WHERE owner = ? AND computer = ?",
            )
            .bind(&owner)
            .bind(&computer)
            .fetch_optional(&mut *connection)
            .await?;
            let Some(token_hash) = token_hash else {
                return Ok(false);
            };
            let updated = sqlx::query(
                "UPDATE computer_tokens SET finalized = 1 WHERE token_hash = ? AND computer_id = ?",
            )
            .bind(token_hash.as_slice())
            .bind(&computer)
            .execute(&mut *connection)
            .await?;
            if updated.rows_affected() == 0 {
                // No token row: either this claim predates the reserve (a
                // version 2 database's crash window) or the token belongs to
                // another Computer. The latter is refused without saying
                // which.
                let bound: Option<String> = sqlx::query_scalar(
                    "SELECT computer_id FROM computer_tokens WHERE token_hash = ?",
                )
                .bind(token_hash.as_slice())
                .fetch_optional(&mut *connection)
                .await?;
                match bound.as_deref() {
                    None => {
                        let recovered = sqlx::query(
                            "INSERT INTO computer_tokens \
                             (token_hash, computer_id, created_at, finalized) \
                             VALUES (?, ?, ?, 1) ON CONFLICT(token_hash) DO NOTHING",
                        )
                        .bind(token_hash.as_slice())
                        .bind(&computer)
                        .bind(now)
                        .execute(&mut *connection)
                        .await?
                        .rows_affected();
                        if recovered != 1 {
                            return Err(IdentityError::ClaimNotFinishable);
                        }
                    }
                    Some(bound) if bound == computer => {}
                    Some(_) => return Err(IdentityError::ClaimNotFinishable),
                }
            }

            Ok(true)
        }
        .await;

        finish_immediate(&mut connection, result).await
    }

    async fn release_pairing_at(&self, owner: Id, computer: Id) -> Result<bool, IdentityError> {
        let owner = owner.to_string();
        let computer = computer.to_string();
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            let token_hash: Option<Vec<u8>> = sqlx::query_scalar(
                "SELECT token_hash FROM computer_codes WHERE owner = ? AND computer = ?",
            )
            .bind(&owner)
            .bind(&computer)
            .fetch_optional(&mut *connection)
            .await?;
            let Some(token_hash) = token_hash else {
                return Ok(false);
            };
            sqlx::query(
                "UPDATE computer_codes SET owner = NULL, computer = NULL \
                 WHERE owner = ? AND computer = ?",
            )
            .bind(&owner)
            .bind(&computer)
            .execute(&mut *connection)
            .await?;
            // A claim is only released when its Computer is not recorded, and
            // a recorded Computer is never released, so a token row here is
            // stale.
            sqlx::query("DELETE FROM computer_tokens WHERE token_hash = ? AND computer_id = ?")
                .bind(token_hash.as_slice())
                .bind(&computer)
                .execute(&mut *connection)
                .await?;

            Ok(true)
        }
        .await;

        finish_immediate(&mut connection, result).await
    }

    /// Ends one of the account's sessions, as a sign-out does.
    pub async fn end_session(&self, account: Id, session: Id) -> Result<bool, IdentityError> {
        let removed = sqlx::query("DELETE FROM sessions WHERE id = ? AND account_id = ?")
            .bind(session.to_string())
            .bind(account.to_string())
            .execute(&self.pool)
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
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            if !caller_live(&mut connection, account, caller).await? {
                return Err(IdentityError::SessionEnded);
            }
            let rows = sqlx::query("SELECT id FROM sessions WHERE account_id = ?")
                .bind(account.to_string())
                .fetch_all(&mut *connection)
                .await?;
            let mut revoked = Vec::with_capacity(rows.len());
            for row in &rows {
                let id: String = row.try_get("id")?;
                revoked.push(id.parse().map_err(|_| IdentityError::Corrupt)?);
            }
            sqlx::query("DELETE FROM sessions WHERE account_id = ?")
                .bind(account.to_string())
                .execute(&mut *connection)
                .await?;

            Ok(revoked)
        }
        .await;

        finish_immediate(&mut connection, result).await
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
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            if let Some(answer) =
                recorded_identity_command(&mut connection, command, fingerprint, account).await?
            {
                return Ok(answer);
            }
            if !caller_live(&mut connection, account, caller).await? {
                return Err(IdentityError::SessionEnded);
            }
            let removed = sqlx::query("DELETE FROM sessions WHERE id = ? AND account_id = ?")
                .bind(session.to_string())
                .bind(account.to_string())
                .execute(&mut *connection)
                .await?;
            if removed.rows_affected() == 0 {
                return Err(IdentityError::SessionNotFound);
            }
            let answer = serde_json::json!({
                "user": account.to_string(),
                "session": session.to_string(),
                "revoked": true,
            });
            record_command_answer(&mut connection, command, fingerprint, &answer).await?;

            Ok(answer)
        }
        .await;

        finish_immediate(&mut connection, result).await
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
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            if let Some(answer) =
                recorded_identity_command(&mut connection, command, fingerprint, account).await?
            {
                return Ok(answer);
            }
            if !caller_live(&mut connection, account, caller).await? {
                return Err(IdentityError::SessionEnded);
            }
            let rows = sqlx::query("SELECT id FROM sessions WHERE account_id = ?")
                .bind(account.to_string())
                .fetch_all(&mut *connection)
                .await?;
            let mut revoked = Vec::with_capacity(rows.len());
            for row in &rows {
                let id: String = row.try_get("id")?;
                revoked.push(id);
            }
            sqlx::query("DELETE FROM sessions WHERE account_id = ?")
                .bind(account.to_string())
                .execute(&mut *connection)
                .await?;
            let answer = serde_json::json!({
                "user": account.to_string(),
                "revoked": revoked,
            });
            record_command_answer(&mut connection, command, fingerprint, &answer).await?;

            Ok(answer)
        }
        .await;

        finish_immediate(&mut connection, result).await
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
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            if let Some(answer) =
                recorded_identity_command(&mut connection, command, fingerprint, account).await?
            {
                return Ok(answer);
            }
            if !caller_live(&mut connection, account, current_session).await? {
                return Err(IdentityError::SessionEnded);
            }
            let stored: String =
                sqlx::query_scalar("SELECT password_hash FROM accounts WHERE id = ?")
                    .bind(account.to_string())
                    .fetch_one(&mut *connection)
                    .await?;
            let parsed = PasswordHash::new(&stored).map_err(|_| IdentityError::Corrupt)?;
            Argon2::default()
                .verify_password(current_password.as_bytes(), &parsed)
                .map_err(|_| IdentityError::WrongPassword)?;
            let password_hash = hash_password(new_password)?;
            sqlx::query("UPDATE accounts SET password_hash = ? WHERE id = ?")
                .bind(password_hash)
                .bind(account.to_string())
                .execute(&mut *connection)
                .await?;
            let rows = sqlx::query("SELECT id FROM sessions WHERE account_id = ? AND id != ?")
                .bind(account.to_string())
                .bind(current_session.to_string())
                .fetch_all(&mut *connection)
                .await?;
            let mut revoked = Vec::with_capacity(rows.len());
            for row in &rows {
                let id: String = row.try_get("id")?;
                revoked.push(id);
            }
            sqlx::query("DELETE FROM sessions WHERE account_id = ? AND id != ?")
                .bind(account.to_string())
                .bind(current_session.to_string())
                .execute(&mut *connection)
                .await?;
            let answer = serde_json::json!({
                "user": account.to_string(),
                "changed": true,
                "revoked": revoked,
            });
            record_command_answer(&mut connection, command, fingerprint, &answer).await?;

            Ok(answer)
        }
        .await;

        finish_immediate(&mut connection, result).await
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
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            if let Some(answer) =
                recorded_identity_command(&mut connection, command, fingerprint, account).await?
            {
                return Ok(AuthenticatorStarted::Recorded { answer });
            }
            let stored = sqlx::query(
                "INSERT INTO authenticators (account_id, sealed, confirmed, last_step, created_at) \
                 VALUES (?, ?, 0, -1, ?) \
                 ON CONFLICT(account_id) DO UPDATE SET sealed = excluded.sealed, \
                 confirmed = 0, last_step = -1, created_at = excluded.created_at \
                 WHERE authenticators.confirmed = 0",
            )
            .bind(account.to_string())
            .bind(sealed)
            .bind(now())
            .execute(&mut *connection)
            .await?
            .rows_affected();
            // A confirmed seed gives way only to a removal with a code, so a
            // session alone cannot replace a User's Authenticator.
            if stored != 1 {
                return Ok(AuthenticatorStarted::Kept);
            }
            let answer = serde_json::json!({ "user": account.to_string(), "started": true });
            record_command_answer(&mut connection, command, fingerprint, &answer).await?;

            Ok(AuthenticatorStarted::Made)
        }
        .await;

        finish_immediate(&mut connection, result).await
    }

    /// Returns the account a display name belongs to, compared without case.
    pub async fn account_by_name(
        &self,
        display_name: &str,
    ) -> Result<Option<Account>, IdentityError> {
        let row = sqlx::query(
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
    ) -> Result<i64, IdentityError> {
        // One guarded writer decides every condition and the answer: the
        // session's liveness, the account's room, the row, and the timestamp
        // it reports. The cutoffs are sampled after the lock, so a session
        // that crosses its lifetime during the wait is refused.
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let now = Timestamp::now().as_microseconds();
        let (idle, aged) = liveness_cutoffs(now);
        let inserted = sqlx::query_scalar::<_, i64>(
            "INSERT INTO passkeys (credential_id, account_id, passkey, created_at) \
             SELECT ?, ?, ?, ? \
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
                let (live, held): (i64, i64) = sqlx::query_as(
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
        let mut transaction = self
            .pool
            .begin_with(sqlx::AssertSqlSafe("BEGIN IMMEDIATE"))
            .await?;
        let result = async {
            let stored: Option<String> = sqlx::query_scalar(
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
                let moved = sqlx::query(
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
            let (token, _session) =
                issue_session_in(&mut transaction, account, client, Some(credential_id)).await?;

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
        let rows = sqlx::query(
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
        let ended = if removed == 1 {
            sqlx::query_scalar::<_, String>(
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
        let owner: Option<String> =
            sqlx::query_scalar("SELECT account_id FROM passkeys WHERE credential_id = ?")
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
        let row = sqlx::query("SELECT sealed, confirmed FROM authenticators WHERE account_id = ?")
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
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            if let Some(answer) =
                recorded_identity_command(&mut connection, command, fingerprint, account).await?
            {
                return Ok(AuthenticatorChange::Recorded { answer });
            }
            let confirmed = sqlx::query(
                "UPDATE authenticators SET confirmed = 1, last_step = ? \
                 WHERE account_id = ? AND confirmed = 0 AND sealed = ? AND last_step < ?",
            )
            .bind(i64::try_from(step).unwrap_or(i64::MAX))
            .bind(account.to_string())
            .bind(sealed)
            .bind(i64::try_from(step).unwrap_or(i64::MAX))
            .execute(&mut *connection)
            .await?
            .rows_affected();
            if confirmed != 1 {
                return Ok(AuthenticatorChange::Absent);
            }
            let answer = serde_json::json!({
                "user": account.to_string(),
                "enabled": true,
            });
            record_command_answer(&mut connection, command, fingerprint, &answer).await?;

            Ok(AuthenticatorChange::Changed { answer })
        }
        .await;

        finish_immediate(&mut connection, result).await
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
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            if let Some(answer) =
                recorded_identity_command(&mut connection, command, fingerprint, caller).await?
            {
                return Ok(AuthenticatorChange::Recorded { answer });
            }
            let step = step.map(|step| i64::try_from(step).unwrap_or(i64::MAX));
            let removed = sqlx::query(
                "DELETE FROM authenticators \
                 WHERE account_id = ? AND (? IS NULL OR (sealed = ? AND last_step < ?))",
            )
            .bind(user.to_string())
            .bind(sealed)
            .bind(sealed)
            .bind(step)
            .execute(&mut *connection)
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
            record_command_answer(&mut connection, command, fingerprint, &answer).await?;

            Ok(AuthenticatorChange::Changed { answer })
        }
        .await;

        finish_immediate(&mut connection, result).await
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
        let mut connection = self.pool.acquire().await?;
        recorded_identity_command(&mut connection, command, fingerprint, account).await
    }

    /// Returns every account with a confirmed Authenticator.
    pub async fn confirmed_authenticators(
        &self,
    ) -> Result<std::collections::HashSet<Id>, IdentityError> {
        let rows = sqlx::query_scalar::<_, String>(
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
        let mut connection = self.pool.acquire().await?;
        begin_immediate(&mut connection).await?;
        let result = async {
            let current: String =
                sqlx::query_scalar("SELECT password_hash FROM accounts WHERE id = ?")
                    .bind(account.to_string())
                    .fetch_one(&mut *connection)
                    .await?;
            if current != password_hash {
                return Err(IdentityError::SignInChanged);
            }
            let seed: Option<(Vec<u8>, i64)> =
                sqlx::query_as("SELECT sealed, confirmed FROM authenticators WHERE account_id = ?")
                    .bind(account.to_string())
                    .fetch_optional(&mut *connection)
                    .await?;
            let Some((stored, confirmed)) = seed else {
                return Err(IdentityError::SignInChanged);
            };
            if confirmed == 0 || stored != sealed {
                return Err(IdentityError::SignInChanged);
            }
            let consumed = sqlx::query(
                "UPDATE authenticators SET last_step = ? \
                 WHERE account_id = ? AND last_step < ?",
            )
            .bind(step)
            .bind(account.to_string())
            .bind(step)
            .execute(&mut *connection)
            .await?
            .rows_affected();
            if consumed != 1 {
                return Err(IdentityError::CodeUsed);
            }
            let (token, _session) =
                issue_session_in(&mut connection, account, client, None).await?;

            Ok(token)
        }
        .await;

        finish_immediate(&mut connection, result).await
    }

    /// Signs a client in as an account whose right to a session another
    /// step already checked, as the Authenticator code does.
    pub async fn issue_session(
        &self,
        account: Id,
        client: SessionClient,
    ) -> Result<(String, Session), IdentityError> {
        let mut connection = self.pool.acquire().await?;
        issue_session_in(&mut connection, account, client, None).await
    }
}

/// Inserts a session for an account, inside a transaction or on its own.
async fn issue_session_in(
    connection: &mut sqlx::SqliteConnection,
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
    };
    sqlx::query(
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

/// Takes the write lock up front for a write transaction.
///
/// `sqlx`'s `begin()` starts a deferred transaction. In WAL mode a deferred
/// transaction that reads first and writes after another writer commits is
/// refused with SQLITE_BUSY immediately: the busy handler does not retry an
/// expired snapshot. `BEGIN IMMEDIATE` waits for the writer lock instead (up
/// to the busy timeout set in [`Identity::open`]).
async fn begin_immediate(connection: &mut sqlx::SqliteConnection) -> Result<(), IdentityError> {
    sqlx::query("BEGIN IMMEDIATE")
        .execute(&mut *connection)
        .await?;

    Ok(())
}

/// Commits `result`'s transaction, or rolls it back when it carries an error.
async fn finish_immediate<T>(
    connection: &mut sqlx::SqliteConnection,
    result: Result<T, IdentityError>,
) -> Result<T, IdentityError> {
    match result {
        Ok(value) => {
            sqlx::query("COMMIT").execute(&mut *connection).await?;
            Ok(value)
        }
        Err(error) => {
            let _ = sqlx::query("ROLLBACK").execute(&mut *connection).await;
            Err(error)
        }
    }
}

/// How stale a session's last activity may be before a read writes it.
const SESSION_SEEN_INTERVAL: i64 = 60_000_000;

/// A session that acts at least once in this window stays signed in.
pub const SESSION_IDLE_TTL_SECS: i64 = 30 * 24 * 60 * 60;

/// The cutoffs a live session is newer than: one for its last activity and
/// one for the moment it signed in, both in microseconds.
fn liveness_cutoffs(now: i64) -> (i64, i64) {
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
async fn touch_session(
    pool: &sqlx::SqlitePool,
    session: Id,
    now: i64,
) -> Result<(), IdentityError> {
    sqlx::query("UPDATE sessions SET last_seen = ? WHERE id = ? AND last_seen < ?")
        .bind(now)
        .bind(session.to_string())
        .bind(now - SESSION_SEEN_INTERVAL)
        .execute(pool)
        .await?;

    Ok(())
}

fn session_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Session, IdentityError> {
    let id: String = row.try_get("session_id")?;
    Ok(Session {
        id: id.parse().map_err(|_| IdentityError::Corrupt)?,
        kind: row.try_get("kind")?,
        name: row.try_get("name")?,
        created_at: row.try_get("session_created_at")?,
        last_seen: row.try_get("session_last_seen")?,
    })
}

fn account_from_row(row: &sqlx::sqlite::SqliteRow) -> Result<Account, IdentityError> {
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

fn validate_display_name(display_name: &str) -> Result<String, IdentityError> {
    let trimmed = display_name.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_DISPLAY_NAME_CHARS {
        return Err(IdentityError::InvalidName);
    }

    Ok(trimmed.to_owned())
}

fn validate_password(password: &str) -> Result<(), IdentityError> {
    if password.len() < MIN_PASSWORD_BYTES {
        return Err(IdentityError::WeakPassword);
    }

    Ok(())
}

fn hash_password(password: &str) -> Result<String, IdentityError> {
    let salt = SaltString::generate(&mut OsRng);
    let hash = Argon2::default()
        .hash_password(password.as_bytes(), &salt)?
        .to_string();

    Ok(hash)
}

fn digest(token: &str) -> [u8; 32] {
    Sha256::digest(token.as_bytes()).into()
}

fn now() -> i64 {
    Timestamp::now().as_microseconds()
}

fn normalize_code(code: &str) -> String {
    // A User may type the code the way it was shown: `XXXX-XXXX`, with the
    // dash and any spaces. The hash names the eight letters alone.
    code.chars()
        .filter(|character| *character != '-' && !character.is_ascii_whitespace())
        .collect::<String>()
        .to_ascii_uppercase()
}

fn random_code() -> String {
    let mut rng = rand::rng();

    (0..CODE_CHARS)
        .map(|_| CODE_ALPHABET[rng.random_range(0..CODE_ALPHABET.len())] as char)
        .collect()
}

fn random_base64(bytes: usize) -> String {
    let mut value = vec![0_u8; bytes];
    rand::rng().fill_bytes(&mut value);

    URL_SAFE_NO_PAD.encode(value)
}

/// Accounts or sign-in failed.
#[derive(Debug, Error)]
pub enum IdentityError {
    /// The database failed.
    #[error("database error: {0}")]
    Database(#[from] sqlx::Error),
    /// The schema could not be created.
    #[error("schema error: {0}")]
    Schema(#[from] schema::SchemaError),
    /// A password could not be hashed.
    #[error("password hash error: {0}")]
    Hash(#[from] argon2::password_hash::Error),
    /// The name is empty or too long.
    #[error("display name is empty or too long")]
    InvalidName,
    /// The password is too short.
    #[error("password is shorter than {MIN_PASSWORD_BYTES} bytes")]
    WeakPassword,
    /// Another account already uses the name.
    #[error("display name is taken")]
    NameTaken,
    /// A command identifier was used for a different request.
    #[error("the command was used for a different request")]
    CommandConflict,
    /// The credential is already registered.
    #[error("that passkey is already registered")]
    PasskeyTaken,
    /// The credential a ceremony verified is no longer on the account.
    #[error("that passkey is no longer on the account")]
    PasskeyMissing,
    /// The assertion's counter did not move the credential forward, so it is
    /// a replay or a clone.
    #[error("that passkey's counter did not move forward")]
    PasskeyReplayed,
    /// The account already holds as many passkeys as it may.
    #[error("this account holds its last passkey")]
    PasskeyLimit,
    /// The caller may not make this change.
    #[error("not allowed")]
    Forbidden,
    /// The Space already has its first account.
    #[error("the Space already has its Space Owner")]
    AlreadyInitialized,
    /// The session making the request was ended before its transaction ran.
    #[error("this session was removed")]
    SessionEnded,
    /// The name or password does not match.
    #[error("invalid credentials")]
    InvalidCredentials,
    /// The password the caller gave for a change is not the account's.
    #[error("the current password is wrong")]
    WrongPassword,
    /// The session does not belong to the account, or it is gone.
    #[error("no such session")]
    SessionNotFound,
    /// A stored value does not decode.
    #[error("identity record is corrupt")]
    Corrupt,
    /// A pairing claim cannot be finished: its code row is gone, or its token
    /// already belongs to another Computer.
    #[error("the pairing claim cannot be finished")]
    ClaimNotFinishable,
    /// The machine's token already belongs to another claim or Computer.
    #[error("the machine token is already in use")]
    TokenTaken,
    /// Too many pairings are waiting for a User, globally or from one source.
    #[error("too many pairings are waiting for a User")]
    TooManyPending,
    /// A device code is unknown, already approved, expired, or out of tries.
    #[error("the device code is not usable")]
    InvalidDeviceCode,
    /// The account has a confirmed Authenticator, which a plain sign-in
    /// cannot answer.
    #[error("the account needs an Authenticator code")]
    CodeRequired,
    /// The password or the Authenticator changed after a challenge was
    /// issued, so the challenge admits no one.
    #[error("the sign-in changed since its challenge")]
    SignInChanged,
    /// The code's time step was already used, as a code is accepted once.
    #[error("the code was already used")]
    CodeUsed,
    /// The label an invitation was given is too long or holds a character a
    /// list cannot show.
    #[error("the invitation label is too long or holds an unprintable character")]
    InvalidLabel,
}

/// What a create-invitation command left behind.
pub enum InvitationCreated {
    /// A fresh invitation, with the secret this answer shows once.
    Made {
        /// The invitation the command made.
        invitation: Invitation,
        /// The secret the link carries.
        secret: String,
        /// The answer the command records, without the secret.
        answer: Value,
        /// The command the matching `neha.invitation.changed` event takes.
        notice: Id,
    },
    /// The answer this command recorded when it ran before.
    Recorded {
        /// The answer the command recorded.
        answer: Value,
        /// The event command still owed, when an earlier attempt did not append
        /// it.
        notice: Option<Id>,
    },
}

/// What a revoke-invitation command left behind.
pub enum InvitationRevoked {
    /// The invitation is revoked, and the command recorded this answer.
    Revoked {
        /// The answer the command recorded.
        answer: Value,
        /// The command the matching `neha.invitation.changed` event takes.
        notice: Id,
    },
    /// The answer this command recorded when it ran before.
    Recorded {
        /// The answer the command recorded.
        answer: Value,
        /// The event command still owed, when an earlier attempt did not append
        /// it.
        notice: Option<Id>,
    },
    /// No pending invitation had that identifier.
    Absent,
}

/// Returns the invitation a repeated create names, if it exists.
async fn existing_invitation(
    connection: &mut sqlx::SqliteConnection,
    id: Id,
    created_by: Id,
) -> Result<Option<Invitation>, IdentityError> {
    let row = sqlx::query(
        "SELECT created_by, created_at, expires_at, label FROM invitations WHERE id = ?",
    )
    .bind(id.to_string())
    .fetch_optional(&mut *connection)
    .await?;
    let Some(row) = row else {
        return Ok(None);
    };
    let owner: String = row.try_get("created_by")?;
    if owner != created_by.to_string() {
        return Err(IdentityError::Corrupt);
    }

    Ok(Some(Invitation {
        id,
        label: row.try_get("label")?,
        created_at: row.try_get("created_at")?,
        expires_at: row.try_get("expires_at")?,
    }))
}

/// Inserts an invitation that takes the command's identifier, and returns it
/// with its secret. Every pending invitation stays: each admits one User.
async fn insert_invitation(
    connection: &mut sqlx::SqliteConnection,
    id: Id,
    created_at: i64,
    created_by: Id,
    label: &str,
) -> Result<(Invitation, String), IdentityError> {
    let mut bytes = [0_u8; 32];
    rand::rng().fill_bytes(&mut bytes);
    let secret = URL_SAFE_NO_PAD.encode(bytes);
    let secret_hash = digest(&secret);
    let expires_at = created_at.saturating_add(INVITATION_TTL_SECS.saturating_mul(1_000_000));

    sqlx::query(
        "INSERT INTO invitations (id, secret_hash, created_by, created_at, expires_at, label) \
         VALUES (?, ?, ?, ?, ?, ?)",
    )
    .bind(id.to_string())
    .bind(secret_hash.as_slice())
    .bind(created_by.to_string())
    .bind(created_at)
    .bind(expires_at)
    .bind(label)
    .execute(&mut *connection)
    .await?;

    Ok((
        Invitation {
            id,
            label: label.to_owned(),
            created_at,
            expires_at,
        },
        secret,
    ))
}

/// Trims an invitation's label and checks its length.
fn validate_label(label: &str) -> Result<String, IdentityError> {
    let trimmed = label.trim();
    if trimmed.chars().count() > MAX_INVITATION_LABEL_CHARS || trimmed.chars().any(is_unprintable) {
        return Err(IdentityError::InvalidLabel);
    }

    Ok(trimmed.to_owned())
}

/// Whether a character has no glyph a list can show: a control code, or a
/// format character that reorders or hides what follows it.
fn is_unprintable(character: char) -> bool {
    character.is_control()
        || matches!(
            character,
            '\u{200B}'..='\u{200F}'
                | '\u{202A}'..='\u{202E}'
                | '\u{2060}'..='\u{2064}'
                | '\u{2066}'..='\u{2069}'
                | '\u{FEFF}'
        )
}

/// The answer a create-invitation command records: the invitation and its
/// maker, never the secret.
fn invitation_created_answer(
    invitation: &Invitation,
    created_by: Id,
) -> Result<Value, IdentityError> {
    let created_at =
        Timestamp::from_microseconds(invitation.created_at).ok_or(IdentityError::Corrupt)?;
    let expires_at =
        Timestamp::from_microseconds(invitation.expires_at).ok_or(IdentityError::Corrupt)?;
    let view = crate::state::InvitationView {
        id: invitation.id,
        label: invitation.label.clone(),
        created_at,
        expires_at,
    };

    serde_json::to_value(serde_json::json!({
        "user": created_by.to_string(),
        "invitation": view,
    }))
    .map_err(|_| IdentityError::Corrupt)
}

/// Returns the answer one of the account's commands recorded.
///
/// The recorded account is checked before the payload, so a command id used by
/// another account answers the same refusal whatever its payload holds.
async fn recorded_identity_command(
    connection: &mut sqlx::SqliteConnection,
    command: Id,
    fingerprint: &str,
    account: Id,
) -> Result<Option<Value>, IdentityError> {
    let row = sqlx::query("SELECT fingerprint, result FROM commands WHERE command_id = ?")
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
    connection: &mut sqlx::SqliteConnection,
    account: Id,
    session: Id,
) -> Result<bool, IdentityError> {
    let live: Option<i64> =
        sqlx::query_scalar("SELECT 1 FROM sessions WHERE id = ? AND account_id = ?")
            .bind(session.to_string())
            .bind(account.to_string())
            .fetch_optional(&mut *connection)
            .await?;

    Ok(live.is_some())
}

/// Records a command's answer in the transaction that changed the identity.
async fn record_command_answer(
    connection: &mut sqlx::SqliteConnection,
    command: Id,
    fingerprint: &str,
    answer: &Value,
) -> Result<(), IdentityError> {
    let stored = serde_json::to_string(answer).map_err(|_| IdentityError::Corrupt)?;
    sqlx::query(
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

/// Returns the event command a change still owes, if it was not appended.
async fn notice_for(
    connection: &mut sqlx::SqliteConnection,
    command: Id,
) -> Result<Option<Id>, IdentityError> {
    let row: Option<String> =
        sqlx::query_scalar("SELECT event_command FROM invitation_notices WHERE command_id = ?")
            .bind(command.to_string())
            .fetch_optional(&mut *connection)
            .await?;

    row.map(|text| text.parse().map_err(|_| IdentityError::Corrupt))
        .transpose()
}

/// Records the event a change owes in the transaction that made the change.
///
/// The event command is chosen here, so an append that a crash interrupted can
/// be retried with the same identifier and answers its earlier events.
async fn record_notice(
    connection: &mut sqlx::SqliteConnection,
    command: Id,
    created_by: Id,
) -> Result<Id, IdentityError> {
    let event_command = Id::new();
    sqlx::query(
        "INSERT INTO invitation_notices (command_id, event_command, author, created_at) \
         VALUES (?, ?, ?, ?)",
    )
    .bind(command.to_string())
    .bind(event_command.to_string())
    .bind(created_by.to_string())
    .bind(now())
    .execute(&mut *connection)
    .await?;

    Ok(event_command)
}

/// What the integration tests need from inside this module.
///
/// Integration tests live in `tests/` and see only the crate's public
/// interface. The fixtures and accessors for the internals the tests inspect
/// live here, behind the `test-support` feature, so a production build keeps
/// them out.
#[cfg(feature = "test-support")]
#[doc(hidden)]
pub mod test_support {
    use neha::id::Id;

    use super::{Account, Identity, IdentityError, Invitation, PairingStart};

    /// The characters a pairing code is drawn from.
    pub const CODE_ALPHABET: &[u8] = super::CODE_ALPHABET;

    /// The statements that create a version-one record.
    pub const VERSION_ONE_STATEMENTS: [&str; 7] = crate::schema::VERSION_ONE_STATEMENTS;

    /// The statements that upgrade a version-one record to version two.
    pub const VERSION_TWO_STATEMENTS: [&str; 2] = crate::schema::VERSION_TWO_STATEMENTS;

    /// Hashes a token the way the identity store does.
    pub fn digest(token: &str) -> [u8; 32] {
        super::digest(token)
    }

    /// The connection pool an identity test queries directly.
    pub fn pool(identity: &Identity) -> &sqlx::SqlitePool {
        &identity.pool
    }

    impl Identity {
        /// Adds an account beyond the first one; for tests.
        pub async fn test_add_account_for_test(
            &self,
            display_name: &str,
            password: &str,
        ) -> Result<Account, IdentityError> {
            self.add_account_for_test(display_name, password).await
        }

        /// Makes an invitation at an explicit instant, for tests of expiry.
        pub async fn test_create_invitation_at(
            &self,
            id: Id,
            created_at: i64,
            created_by: Id,
        ) -> Result<(Invitation, Option<String>), IdentityError> {
            self.create_invitation_at(id, created_at, created_by, "")
                .await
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
        ) -> Result<Option<super::PairingRequest>, IdentityError> {
            self.pairing_request_at(now, code).await
        }

        /// Returns the state a machine polls for at an explicit instant.
        pub async fn test_pairing_at(
            &self,
            now: i64,
            device: &str,
            poll_secret: &str,
        ) -> Result<Option<super::PairingState>, IdentityError> {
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
