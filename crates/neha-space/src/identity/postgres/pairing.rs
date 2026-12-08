//! Pairing a real Computer to a Space.
//!
//! The machine generates a token and polling secret and keeps them; the Space
//! stores only their digests. A claim reserves the token until the Computer is
//! recorded, and finalization makes that token usable. A failed command
//! releases the claim so the code works again.

use crate::postgres::{space_query, space_query_scalar};

use neha::id::Id;
use sqlx::Row;
use subtle::ConstantTimeEq;

use super::{PostgresIdentity, finish_transaction, lock_invariant};
use crate::identity::{
    DEVICE_BYTES, IdentityError, digest, normalize_code, now, random_base64, random_code,
};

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

/// The Space's memory of pairing attempts that are running or failed.
///
/// A pairing code is cheap to guess at if a caller may fire attempts in
/// parallel: two connections could both read a count below the limit and both
/// proceed. An attempt therefore takes its place before any asynchronous work
/// starts, and releases it once the attempt ends. Only failed attempts stay
/// counted for the window; a success frees its place at once.
///
/// The book lives in memory, so it resets when the Space restarts. Each
/// account has its own count; unrelated accounts never block one another.
/// What a Space tells a machine when pairing starts.
pub use crate::identity::sqlite::pairing::PairingStart;

/// What a machine learns when it polls its pairing.
pub use crate::identity::sqlite::pairing::PairingState;

/// What the Space knows about a pairing before a User approves it.
pub use crate::identity::sqlite::pairing::PairingRequest;

/// A pairing a User claimed, as the start-up reconciliation sees it.
pub use crate::identity::sqlite::pairing::PairingClaim;

impl PostgresIdentity {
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
        self.execute_write(
            space_query(
                self.space_id,
                "UPDATE computer_codes SET expires_at = 0 WHERE owner = ? AND computer = ?",
            )
            .bind(owner.to_string())
            .bind(computer.to_string()),
        )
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
        let rows = space_query(
            self.space_id,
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

    pub(super) async fn begin_pairing_at(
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
        // A transaction-scoped advisory lock serializes the quota check and
        // insert across independent processes.
        let (_permit, mut transaction) = self.begin_permitted().await?;
        lock_invariant(&mut transaction, &format!("neha:pairing:{}", self.space_id)).await?;
        let inserted = async {
            // An expired pairing can never be approved again, so its row stops
            // holding a place. Only an unclaimed row is cleaned up here: a
            // claim belongs to a command or the start-up reconciliation, never
            // to the expiry sweeper.
            space_query(
                self.space_id,
                "DELETE FROM computer_codes WHERE expires_at <= ? AND owner IS NULL",
            )
            .bind(now)
            .execute(&mut *transaction)
            .await?;
            let waiting: i64 = space_query_scalar(
                self.space_id,
                "SELECT COUNT(*) FROM computer_codes WHERE owner IS NULL AND expires_at > ?",
            )
            .bind(now)
            .fetch_one(&mut *transaction)
            .await?;
            if waiting >= MAX_PENDING_PAIRINGS {
                return Err(IdentityError::TooManyPending);
            }
            let from_source: i64 = space_query_scalar(
                self.space_id,
                "SELECT COUNT(*) FROM computer_codes \
                 WHERE owner IS NULL AND expires_at > ? AND source = ?",
            )
            .bind(now)
            .bind(source)
            .fetch_one(&mut *transaction)
            .await?;
            if from_source >= MAX_PENDING_PER_SOURCE {
                return Err(IdentityError::TooManyPending);
            }
            // A waiting code names one machine. Generate until the hash is
            // free; the invariant lock prevents another start from taking the
            // hash between this check and the insert.
            let (code, code_hash) = loop {
                let code = random_code();
                let code_hash = digest(&code);
                let taken: Option<i64> = space_query_scalar(
                    self.space_id,
                    "SELECT 1 FROM computer_codes WHERE code_hash = ? LIMIT 1",
                )
                .bind(code_hash.as_slice())
                .fetch_optional(&mut *transaction)
                .await?;
                if taken.is_none() {
                    break (code, code_hash);
                }
            };
            space_query(
                self.space_id,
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
            .execute(&mut *transaction)
            .await?;

            Ok(code)
        }
        .await;
        let code = inserted?;
        transaction.commit().await?;
        Ok(PairingStart { device, code })
    }

    pub(super) async fn pairing_at(
        &self,
        now: i64,
        device: &str,
        poll_secret: &str,
    ) -> Result<Option<PairingState>, IdentityError> {
        let row = space_query(
            self.space_id,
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
                let finalized: bool = space_query_scalar(
                    self.space_id,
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

    pub(super) async fn pairing_request_at(
        &self,
        now: i64,
        code: &str,
    ) -> Result<Option<PairingRequest>, IdentityError> {
        let code_hash = digest(&normalize_code(code));
        // Reserve the write lock before reading, so another writer cannot make
        // this snapshot stale between a check and its write.
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let updated = space_query(
            self.space_id,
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
        let row = space_query(
            self.space_id,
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

    pub(super) async fn reserve_pairing_at(
        &self,
        now: i64,
        code: &str,
        owner: Id,
        computer: Id,
    ) -> Result<bool, IdentityError> {
        let code_hash = digest(&normalize_code(code));
        let owner = owner.to_string();
        let computer = computer.to_string();
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            // The compare-and-set is the claim: one update wins the row, and
            // no other statement can run between the check and the write.
            let updated = space_query(
                self.space_id,
                "UPDATE computer_codes SET owner = ?, computer = ? \
                 WHERE code_hash = ? AND owner IS NULL AND expires_at > ? AND tries < ?",
            )
            .bind(&owner)
            .bind(&computer)
            .bind(code_hash.as_slice())
            .bind(now)
            .bind(MAX_CODE_TRIES)
            .execute(&mut *transaction)
            .await?;
            if updated.rows_affected() != 1 {
                return Ok(false);
            }
            let token_hash: Vec<u8> = space_query_scalar(
                self.space_id,
                "SELECT token_hash FROM computer_codes WHERE owner = ? AND computer = ?",
            )
            .bind(&owner)
            .bind(&computer)
            .fetch_one(&mut *transaction)
            .await?;
            // Reserve the machine's token here, before the Computer is
            // published. The primary key is the uniqueness constraint: if the
            // token already belongs to another claim or Computer, the reserve
            // fails and the whole claim rolls back, so no Computer can be
            // recorded with a token it cannot own.
            let inserted = space_query(
                self.space_id,
                "INSERT INTO computer_tokens (token_hash, computer_id, created_at, finalized) \
                 VALUES (?, ?, ?, 0)",
            )
            .bind(token_hash.as_slice())
            .bind(&computer)
            .bind(now)
            .execute(&mut *transaction)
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

        finish_transaction(transaction, result).await
    }

    async fn finalize_pairing_at(
        &self,
        now: i64,
        owner: Id,
        computer: Id,
    ) -> Result<bool, IdentityError> {
        let owner = owner.to_string();
        let computer = computer.to_string();
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            let token_hash: Option<Vec<u8>> = space_query_scalar(
                self.space_id,
                "SELECT token_hash FROM computer_codes WHERE owner = ? AND computer = ?",
            )
            .bind(&owner)
            .bind(&computer)
            .fetch_optional(&mut *transaction)
            .await?;
            let Some(token_hash) = token_hash else {
                return Ok(false);
            };
            let updated = space_query(
                self.space_id,
                "UPDATE computer_tokens SET finalized = 1 WHERE token_hash = ? AND computer_id = ?",
            )
            .bind(token_hash.as_slice())
            .bind(&computer)
            .execute(&mut *transaction)
            .await?;
            if updated.rows_affected() == 0 {
                // No token row: either this claim predates the reserve (a
                // version 2 database's crash window) or the token belongs to
                // another Computer. The latter is refused without saying
                // which.
                let bound: Option<String> = space_query_scalar(
                    self.space_id,
                    "SELECT computer_id FROM computer_tokens WHERE token_hash = ?",
                )
                .bind(token_hash.as_slice())
                .fetch_optional(&mut *transaction)
                .await?;
                match bound.as_deref() {
                    None => {
                        let recovered = space_query(
                            self.space_id,
                            "INSERT INTO computer_tokens \
                             (token_hash, computer_id, created_at, finalized) \
                             VALUES (?, ?, ?, 1) ON CONFLICT(space_id, token_hash) DO NOTHING",
                        )
                        .bind(token_hash.as_slice())
                        .bind(&computer)
                        .bind(now)
                        .execute(&mut *transaction)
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

        finish_transaction(transaction, result).await
    }

    async fn release_pairing_at(&self, owner: Id, computer: Id) -> Result<bool, IdentityError> {
        let owner = owner.to_string();
        let computer = computer.to_string();
        let (_identity_permit, mut transaction) = self.begin_permitted().await?;
        let result = async {
            let token_hash: Option<Vec<u8>> = space_query_scalar(
                self.space_id,
                "SELECT token_hash FROM computer_codes WHERE owner = ? AND computer = ?",
            )
            .bind(&owner)
            .bind(&computer)
            .fetch_optional(&mut *transaction)
            .await?;
            let Some(token_hash) = token_hash else {
                return Ok(false);
            };
            space_query(
                self.space_id,
                "UPDATE computer_codes SET owner = NULL, computer = NULL \
                 WHERE owner = ? AND computer = ?",
            )
            .bind(&owner)
            .bind(&computer)
            .execute(&mut *transaction)
            .await?;
            // A claim is only released when its Computer is not recorded, and
            // a recorded Computer is never released, so a token row here is
            // stale.
            space_query(
                self.space_id,
                "DELETE FROM computer_tokens WHERE token_hash = ? AND computer_id = ?",
            )
            .bind(token_hash.as_slice())
            .bind(&computer)
            .execute(&mut *transaction)
            .await?;

            Ok(true)
        }
        .await;

        finish_transaction(transaction, result).await
    }
}
