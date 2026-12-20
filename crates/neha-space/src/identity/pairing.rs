//! Pairing a real Computer to a Space.
//!
//! The machine generates a token and polling secret and keeps them; the Space
//! stores only their digests. A claim reserves the token until the Computer is
//! recorded, and finalization makes that token usable. A failed command
//! releases the claim so the code works again.

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use neha::id::Id;
use subtle::ConstantTimeEq;

use crate::identity::{
    DEVICE_BYTES, Identity, IdentityError, MAX_PENDING_PAIRINGS, MAX_PENDING_PER_SOURCE,
    PAIRING_TTL_SECS, digest, normalize_code, now, random_base64, random_code,
};
use neha_sql::db::{LockKey, is_unique_violation};

/// How many tries a pairing code allows before it is void.
pub const MAX_CODE_TRIES: i64 = 5;

const PAIRING_ATTEMPTS: usize = 10;
/// The window pairing attempts are counted over.
const PAIRING_WINDOW: Duration = Duration::from_secs(60);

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
#[derive(Default)]
pub struct PairingAttempts {
    /// Attempts that started and have not settle()d yet, by account.
    running: HashMap<Id, Vec<Instant>>,
    /// Failed attempts by account, inside the window.
    failures: HashMap<Id, Vec<Instant>>,
}

impl PairingAttempts {
    /// Takes one attempt place for an account before its lookup runs.
    ///
    /// Returns `false` when the account already has a full window of attempts
    /// or failed ones. The caller must call [`settle`](Self::settle) whatever
    /// the attempt's outcome, or its place stays taken until the window moves.
    pub(crate) fn reserve(&mut self, account: Id) -> bool {
        self.prune();
        let attempts = self.failures.get(&account).map_or(0, Vec::len)
            + self.running.get(&account).map_or(0, Vec::len);
        if attempts >= PAIRING_ATTEMPTS {
            return false;
        }
        self.running
            .entry(account)
            .or_default()
            .push(Instant::now());

        true
    }

    /// Releases the place [`reserve`](Self::reserve) took.
    ///
    /// A failed attempt stays counted for the window; a successful one or one
    /// whose lookup failed for a reason the User did not cause frees the place.
    pub(crate) fn settle(&mut self, account: Id, failed: bool) {
        if let Some(running) = self.running.get_mut(&account) {
            running.pop();
            if running.is_empty() {
                self.running.remove(&account);
            }
        }
        if failed {
            self.failures
                .entry(account)
                .or_default()
                .push(Instant::now());
        }
    }

    /// Drops attempts and failures that aged out of their window.
    fn prune(&mut self) {
        let now = Instant::now();
        self.running.retain(|_, attempts| {
            attempts.retain(|at| now.duration_since(*at) < PAIRING_WINDOW);
            !attempts.is_empty()
        });
        self.failures.retain(|_, attempts| {
            attempts.retain(|at| now.duration_since(*at) < PAIRING_WINDOW);
            !attempts.is_empty()
        });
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

impl Identity {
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
        let mut tx = self.begin_write().await?;
        {
            let mut exec = tx.exec();
            let mut q = exec.sql();
            q.push("UPDATE computer_codes SET expires_at = 0 WHERE ")
                .where_space()
                .push("owner = ")
                .bind(owner)
                .push(" AND computer = ")
                .bind(computer);
            exec.execute(q).await.map_err(crate::identity::database)?;
        }
        tx.commit().await.map_err(crate::identity::database)?;
        Ok(())
    }

    /// Returns every pairing that a User claimed, final or not.
    ///
    /// The Space reconciles these with its record at start: a claim whose
    /// Computer is not recorded is rolled back, and a recorded Computer whose
    /// claim is not final is finished. That closes both crash windows between
    /// claiming a code, appending the record, and writing the token.
    pub async fn pairing_claims(&self) -> Result<Vec<PairingClaim>, IdentityError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT c.owner, c.computer, EXISTS(SELECT 1 FROM computer_tokens t WHERE ")
            .where_space_of("t")
            .push(
                "t.token_hash = c.token_hash AND t.computer_id = c.computer \
                 AND t.finalized = 1) AS finalized \
                 FROM computer_codes c WHERE ",
            )
            .where_space_of("c")
            .push("c.owner IS NOT NULL");
        let rows = exec.fetch_all(q).await.map_err(crate::identity::database)?;
        let mut claims = Vec::with_capacity(rows.len());
        for row in rows {
            let owner = row
                .get_opt_str("owner")
                .map_err(crate::identity::database)?;
            let computer = row
                .get_opt_str("computer")
                .map_err(crate::identity::database)?;
            let (Some(owner), Some(computer)) = (owner, computer) else {
                return Err(IdentityError::Corrupt);
            };
            claims.push(PairingClaim {
                owner: owner.parse().map_err(|_| IdentityError::Corrupt)?,
                computer: computer.parse().map_err(|_| IdentityError::Corrupt)?,
                finalized: row
                    .get_bool("finalized")
                    .map_err(crate::identity::database)?,
            });
        }
        Ok(claims)
    }

    /// Returns the pairing state of the named Computers in this Space.
    ///
    /// One query answers the whole roster: a listing must not ask per row, and
    /// scoping the statement to this Space keeps another Space's credentials
    /// out of the answer. `true` means a finalized credential can authenticate
    /// as the Computer; `false` means no credential row exists at all. An
    /// absent entry means the only row is reserved and not final, so the
    /// caller must report the state as unknown instead of guessing.
    pub async fn paired_computers(
        &self,
        computers: &[Id],
    ) -> Result<HashMap<Id, bool>, IdentityError> {
        if computers.is_empty() {
            return Ok(HashMap::new());
        }
        let requested: Vec<String> = computers.iter().map(ToString::to_string).collect();
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push("SELECT computer_id, finalized FROM computer_tokens WHERE ")
            .where_space()
            .push("computer_id ")
            // One JSON array binding on SQLite keeps a large roster far under
            // its placeholder limit; PostgreSQL binds the array as `ANY`.
            .in_json_or_array(&requested);
        let rows = exec.fetch_all(q).await.map_err(crate::identity::database)?;
        let mut finalized = HashSet::new();
        let mut reserved = HashSet::new();
        for row in rows {
            let computer = row.col_id(0).map_err(crate::identity::database)?;
            if row.col_i64(1).map_err(crate::identity::database)? == 1 {
                finalized.insert(computer);
            } else {
                reserved.insert(computer);
            }
        }
        let mut pairing = HashMap::with_capacity(computers.len());
        for computer in computers {
            if finalized.contains(computer) {
                pairing.insert(*computer, true);
            } else if !reserved.contains(computer) {
                pairing.insert(*computer, false);
            }
        }
        Ok(pairing)
    }

    pub(crate) async fn begin_pairing_at(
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

        let mut tx = self.begin_write().await?;
        let code = {
            let mut exec = tx.exec();
            if let Some(space_id) = self.space_id_string() {
                exec.lock(LockKey::SpacePairing(&space_id))
                    .await
                    .map_err(crate::identity::database)?;
            }

            let mut sweep = exec.sql();
            sweep
                .push("DELETE FROM computer_codes WHERE ")
                .where_space()
                .push("expires_at <= ")
                .bind(now)
                .push(" AND owner IS NULL");
            exec.execute(sweep)
                .await
                .map_err(crate::identity::database)?;

            let mut waiting_q = exec.sql();
            waiting_q
                .push("SELECT COUNT(*) FROM computer_codes WHERE ")
                .where_space()
                .push("owner IS NULL AND expires_at > ")
                .bind(now);
            let waiting = exec
                .fetch_i64(waiting_q)
                .await
                .map_err(crate::identity::database)?;
            if waiting >= MAX_PENDING_PAIRINGS {
                return Err(IdentityError::TooManyPending);
            }

            let mut source_q = exec.sql();
            source_q
                .push("SELECT COUNT(*) FROM computer_codes WHERE ")
                .where_space()
                .push("owner IS NULL AND expires_at > ")
                .bind(now)
                .push(" AND source = ")
                .bind(source);
            let from_source = exec
                .fetch_i64(source_q)
                .await
                .map_err(crate::identity::database)?;
            if from_source >= MAX_PENDING_PER_SOURCE {
                return Err(IdentityError::TooManyPending);
            }

            let (code, code_hash) = loop {
                let code = random_code();
                let code_hash = digest(&code);
                let mut check = exec.sql();
                check
                    .push("SELECT EXISTS(SELECT 1 FROM computer_codes WHERE ")
                    .where_space()
                    .push("code_hash = ")
                    .bind(&code_hash)
                    .push(")");
                if !exec
                    .fetch_bool(check)
                    .await
                    .map_err(crate::identity::database)?
                {
                    break (code, code_hash);
                }
            };

            let mut insert = exec.sql();
            insert
                .insert("computer_codes")
                .col("device_id", device.as_str())
                .col("code_hash", &code_hash)
                .col("poll_hash", &poll_hash)
                .col("token_hash", &token_hash)
                .col("machine", machine)
                .col("workspace", workspace)
                .col("owner", None::<&str>)
                .col("computer", None::<&str>)
                .col("created_at", now)
                .col("expires_at", expires_at)
                .col("tries", 0_i64)
                .col("source", source)
                .finish();
            exec.execute(insert)
                .await
                .map_err(crate::identity::database)?;

            code
        };
        tx.commit().await.map_err(crate::identity::database)?;
        Ok(PairingStart { device, code })
    }

    pub(crate) async fn pairing_at(
        &self,
        now: i64,
        device: &str,
        poll_secret: &str,
    ) -> Result<Option<PairingState>, IdentityError> {
        let mut read = self.begin_read().await?;
        let mut exec = read.exec();
        let mut q = exec.sql();
        q.push(
            "SELECT poll_hash, token_hash, owner, computer, expires_at FROM computer_codes WHERE ",
        )
        .where_space()
        .push("device_id = ")
        .bind(device);
        let Some(row) = exec
            .fetch_optional(q)
            .await
            .map_err(crate::identity::database)?
        else {
            return Ok(None);
        };

        let poll_hash = row
            .get_bytes("poll_hash")
            .map_err(crate::identity::database)?;
        let matches: bool = digest(poll_secret)
            .as_slice()
            .ct_eq(poll_hash.as_slice())
            .into();
        if !matches {
            return Ok(None);
        }

        let expires_at = row
            .get_i64("expires_at")
            .map_err(crate::identity::database)?;
        if now >= expires_at {
            return Ok(None);
        }
        let token_hash = row
            .get_bytes("token_hash")
            .map_err(crate::identity::database)?;
        let owner = row
            .get_opt_str("owner")
            .map_err(crate::identity::database)?;
        let computer = row
            .get_opt_str("computer")
            .map_err(crate::identity::database)?;
        match (owner, computer) {
            (Some(_), Some(computer)) => {
                let computer: Id = computer.parse().map_err(|_| IdentityError::Corrupt)?;
                let mut finalized_q = exec.sql();
                finalized_q
                    .push("SELECT EXISTS(SELECT 1 FROM computer_tokens WHERE ")
                    .where_space()
                    .push("token_hash = ")
                    .bind(&token_hash)
                    .push(" AND computer_id = ")
                    .bind(computer)
                    .push(" AND finalized = 1)");
                let finalized = exec
                    .fetch_bool(finalized_q)
                    .await
                    .map_err(crate::identity::database)?;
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

    pub(crate) async fn pairing_request_at(
        &self,
        now: i64,
        code: &str,
    ) -> Result<Option<PairingRequest>, IdentityError> {
        let code_hash = digest(&normalize_code(code));
        let mut tx = self.begin_write().await?;
        let request = {
            let mut exec = tx.exec();
            let mut update = exec.sql();
            update
                .push("UPDATE computer_codes SET tries = tries + 1 WHERE ")
                .where_space()
                .push("code_hash = ")
                .bind(&code_hash)
                .push(" AND owner IS NULL AND expires_at > ")
                .bind(now)
                .push(" AND tries < ")
                .bind(MAX_CODE_TRIES);
            if exec
                .execute(update)
                .await
                .map_err(crate::identity::database)?
                != 1
            {
                tx.rollback().await.map_err(crate::identity::database)?;
                return Ok(None);
            }
            let mut select = exec.sql();
            select
                .push("SELECT device_id, machine, workspace FROM computer_codes WHERE ")
                .where_space()
                .push("code_hash = ")
                .bind(&code_hash);
            let row = exec
                .fetch_one(select)
                .await
                .map_err(crate::identity::database)?;
            PairingRequest {
                device: row
                    .get_str("device_id")
                    .map_err(crate::identity::database)?,
                machine: row.get_str("machine").map_err(crate::identity::database)?,
                workspace: row
                    .get_str("workspace")
                    .map_err(crate::identity::database)?,
            }
        };
        tx.commit().await.map_err(crate::identity::database)?;
        Ok(Some(request))
    }

    pub(crate) async fn reserve_pairing_at(
        &self,
        now: i64,
        code: &str,
        owner: Id,
        computer: Id,
    ) -> Result<bool, IdentityError> {
        let code_hash = digest(&normalize_code(code));
        let owner_str = owner.to_string();
        let computer_str = computer.to_string();
        let mut tx = self.begin_write().await?;
        let reserved = {
            let mut exec = tx.exec();
            let mut update = exec.sql();
            update
                .push("UPDATE computer_codes SET owner = ")
                .bind(owner_str.as_str())
                .push(", computer = ")
                .bind(computer_str.as_str())
                .push(" WHERE ")
                .where_space()
                .push("code_hash = ")
                .bind(&code_hash)
                .push(" AND owner IS NULL AND expires_at > ")
                .bind(now)
                .push(" AND tries < ")
                .bind(MAX_CODE_TRIES);
            if exec
                .execute(update)
                .await
                .map_err(crate::identity::database)?
                != 1
            {
                tx.commit().await.map_err(crate::identity::database)?;
                return Ok(false);
            }

            let mut select = exec.sql();
            select
                .push("SELECT token_hash FROM computer_codes WHERE ")
                .where_space()
                .push("owner = ")
                .bind(owner_str.as_str())
                .push(" AND computer = ")
                .bind(computer_str.as_str());
            let token_hash = exec
                .fetch_bytes(select)
                .await
                .map_err(crate::identity::database)?;

            let mut insert = exec.sql();
            insert
                .insert("computer_tokens")
                .col("token_hash", &token_hash)
                .col("computer_id", computer_str.as_str())
                .col("created_at", now)
                .col("finalized", 0_i64)
                .finish();
            exec.execute(insert).await.map_err(|error| {
                if is_unique_violation(&error) {
                    IdentityError::TokenTaken
                } else {
                    crate::identity::database(error)
                }
            })?;
            true
        };
        tx.commit().await.map_err(crate::identity::database)?;
        Ok(reserved)
    }

    async fn finalize_pairing_at(
        &self,
        now: i64,
        owner: Id,
        computer: Id,
    ) -> Result<bool, IdentityError> {
        let owner_str = owner.to_string();
        let computer_str = computer.to_string();
        let mut tx = self.begin_write().await?;
        let finalized = {
            let mut exec = tx.exec();
            let mut select = exec.sql();
            select
                .push("SELECT token_hash FROM computer_codes WHERE ")
                .where_space()
                .push("owner = ")
                .bind(owner_str.as_str())
                .push(" AND computer = ")
                .bind(computer_str.as_str());
            let Some(token_hash) = exec
                .fetch_opt_bytes(select)
                .await
                .map_err(crate::identity::database)?
            else {
                tx.commit().await.map_err(crate::identity::database)?;
                return Ok(false);
            };

            let mut update = exec.sql();
            update
                .push("UPDATE computer_tokens SET finalized = 1 WHERE ")
                .where_space()
                .push("token_hash = ")
                .bind(&token_hash)
                .push(" AND computer_id = ")
                .bind(computer_str.as_str());
            if exec
                .execute(update)
                .await
                .map_err(crate::identity::database)?
                == 0
            {
                let mut bound_q = exec.sql();
                bound_q
                    .push("SELECT computer_id FROM computer_tokens WHERE ")
                    .where_space()
                    .push("token_hash = ")
                    .bind(&token_hash);
                let bound = exec
                    .fetch_opt_str(bound_q)
                    .await
                    .map_err(crate::identity::database)?;
                match bound.as_deref() {
                    None => {
                        let mut recover = exec.sql();
                        recover
                            .insert("computer_tokens")
                            .col("token_hash", &token_hash)
                            .col("computer_id", computer_str.as_str())
                            .col("created_at", now)
                            .col("finalized", 1_i64)
                            .finish()
                            .on_conflict_do_nothing();
                        if exec
                            .execute(recover)
                            .await
                            .map_err(crate::identity::database)?
                            != 1
                        {
                            return Err(IdentityError::ClaimNotFinishable);
                        }
                    }
                    Some(bound) if bound == computer_str => {}
                    Some(_) => return Err(IdentityError::ClaimNotFinishable),
                }
            }
            true
        };
        tx.commit().await.map_err(crate::identity::database)?;
        Ok(finalized)
    }

    async fn release_pairing_at(&self, owner: Id, computer: Id) -> Result<bool, IdentityError> {
        let owner_str = owner.to_string();
        let computer_str = computer.to_string();
        let mut tx = self.begin_write().await?;
        let released = {
            let mut exec = tx.exec();
            let mut select = exec.sql();
            select
                .push("SELECT token_hash FROM computer_codes WHERE ")
                .where_space()
                .push("owner = ")
                .bind(owner_str.as_str())
                .push(" AND computer = ")
                .bind(computer_str.as_str());
            let Some(token_hash) = exec
                .fetch_opt_bytes(select)
                .await
                .map_err(crate::identity::database)?
            else {
                tx.commit().await.map_err(crate::identity::database)?;
                return Ok(false);
            };

            let mut clear_claim = exec.sql();
            clear_claim
                .push("UPDATE computer_codes SET owner = NULL, computer = NULL WHERE ")
                .where_space()
                .push("owner = ")
                .bind(owner_str.as_str())
                .push(" AND computer = ")
                .bind(computer_str.as_str());
            exec.execute(clear_claim)
                .await
                .map_err(crate::identity::database)?;

            let mut del_token = exec.sql();
            del_token
                .push("DELETE FROM computer_tokens WHERE ")
                .where_space()
                .push("token_hash = ")
                .bind(&token_hash)
                .push(" AND computer_id = ")
                .bind(computer_str.as_str());
            exec.execute(del_token)
                .await
                .map_err(crate::identity::database)?;
            true
        };
        tx.commit().await.map_err(crate::identity::database)?;
        Ok(released)
    }
}
