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

use serde_json::Value;

use std::time::Duration;

use base64::Engine as _;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use neha::id::Id;
use neha::time::Timestamp;
use rand::{Rng as _, RngExt as _};
use sha2::{Digest, Sha256};
use sqlx::sqlite::{SqliteConnectOptions, SqlitePoolOptions, SqliteSynchronous};
use sqlx::{Connection, Row, SqlitePool};
use subtle::ConstantTimeEq;
use thiserror::Error;

use crate::home::Home;
use crate::schema;

mod account;
mod pairing;
mod session;
pub(crate) mod ticket;

pub use account::{
    Account, AuthenticatorChange, AuthenticatorStarted, Login, MAX_DISPLAY_NAME_CHARS,
    MAX_PASSKEYS, MIN_PASSWORD_BYTES,
};
pub use pairing::{
    MAX_CODE_TRIES, MAX_PENDING_PAIRINGS, MAX_PENDING_PER_SOURCE, PAIRING_POLL_SECS,
    PAIRING_TTL_SECS, PairingClaim, PairingRequest, PairingStart, PairingState,
};
pub use session::{
    Authenticated, SESSION_AGE_TTL_SECS, SESSION_IDLE_TTL_SECS, Session, SessionClient,
};

use account::account_from_row;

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
